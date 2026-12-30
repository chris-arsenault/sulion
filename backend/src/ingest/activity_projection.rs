use serde_json::Value;
use uuid::Uuid;

use super::ingester::TranscriptSource;
use crate::activity::ActivityState;
use crate::db::Pool;

pub(super) async fn project_latest<'a>(
    pool: &Pool,
    session_uuid: Uuid,
    source: TranscriptSource,
    newest_first: impl Iterator<Item = &'a Value>,
) {
    let mut transitions = newest_first.filter_map(|value| match source {
        TranscriptSource::ClaudeCode => claude_transition(value),
        TranscriptSource::Codex => codex_transition(value),
        // The native title callback reports state even when no transcript step is written.
        TranscriptSource::Antigravity => None,
    });
    let Some(last) = transitions.next() else {
        return;
    };
    // A stop alone cannot clear explicit agent attention. A new turn
    // before that stop would have cleared it in the line-by-line path.
    let prior = if last.0 == ActivityState::AwaitingPrompt {
        transitions.find(|t| t.0 != ActivityState::AwaitingPrompt)
    } else {
        None
    };
    for (state, summary, confidence) in prior.into_iter().chain([last]) {
        if let Err(err) = crate::activity::set_for_current_agent_session(
            pool,
            session_uuid,
            state,
            summary.as_deref(),
            None,
            "ingester",
            confidence,
        )
        .await
        {
            tracing::warn!(%err, %session_uuid, "agent activity projection failed");
        }
    }
}

fn claude_transition(value: &Value) -> Option<(ActivityState, Option<String>, &'static str)> {
    if super::canonical::claude_compaction_subtype(value).is_some()
        || (value.get("type").and_then(Value::as_str) == Some("user")
            && value.get("isMeta").and_then(Value::as_bool) == Some(true))
    {
        return None;
    }
    match value.get("type").and_then(Value::as_str) {
        // A conversational user record — a prompt or a tool result — means the agent
        // is (back to) working. This also clears a needs_input once the
        // interactive tool's result lands.
        Some("user") => Some((ActivityState::Working, first_message_text(value), "derived")),
        // Interactive tools present a selection screen in the terminal
        // and block until the user acts there.
        Some("assistant") => {
            let interactive = interactive_claude_tool(value)?;
            Some((ActivityState::NeedsInput, Some(interactive), "derived"))
        }
        // Claude writes turn telemetry (stop-hook summary, duration) as
        // its last records of a turn — the reliable "turn is over,
        // agent is idle" signal the prompt bar keys off.
        Some("system") => {
            let subtype = value.get("subtype").and_then(Value::as_str);
            if matches!(subtype, Some("turn_duration" | "stop_hook_summary")) {
                Some((ActivityState::AwaitingPrompt, None, "derived"))
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Repair only an ingester report caused by a compaction summary. A later
/// explicit report, transcript append or session switch wins over this snapshot.
pub(super) async fn repair_compaction_activity(pool: &Pool) -> anyhow::Result<()> {
    use chrono::{DateTime, Utc};

    let candidates: Vec<(Uuid, Uuid, DateTime<Utc>, String, i64)> = sqlx::query_as(
        "SELECT ps.id, ps.current_session_uuid, a.updated_at, a.summary, \
                (SELECT MAX(e.byte_offset) FROM events e WHERE e.session_uuid = ps.current_session_uuid) \
         FROM session_activity_state a JOIN pty_sessions ps ON ps.id = a.pty_session_id \
         WHERE a.source = 'ingester' AND a.confidence = 'derived' AND a.state = 'working' \
           AND a.summary IS NOT NULL AND ps.state = 'live' \
           AND ps.agent_runtime_state IN ('starting', 'running') AND EXISTS ( \
               SELECT 1 FROM events e WHERE e.session_uuid = ps.current_session_uuid \
               AND e.agent = 'claude-code' AND e.payload ->> 'isCompactSummary' = 'true' \
           )",
    ).fetch_all(pool).await?;
    for (pty, session, updated_at, summary, through) in candidates {
        let Some((state, summary, confidence)) =
            activity_before_compaction(pool, session, through, &summary).await?
        else {
            continue;
        };
        sqlx::query(
            "UPDATE session_activity_state a SET state = $4, summary = $5, reason = NULL, \
                    confidence = $6, updated_at = NOW() \
             FROM pty_sessions ps WHERE ps.id = a.pty_session_id AND ps.id = $1 \
               AND ps.current_session_uuid = $2 AND ps.state = 'live' \
               AND ps.agent_runtime_state IN ('starting', 'running') \
               AND a.source = 'ingester' AND a.confidence = 'derived' \
               AND a.state = 'working' AND a.updated_at = $3 \
               AND (SELECT MAX(e.byte_offset) FROM events e WHERE e.session_uuid = $2) = $7",
        )
        .bind(pty)
        .bind(session)
        .bind(updated_at)
        .bind(state.as_str())
        .bind(summary)
        .bind(confidence)
        .bind(through)
        .execute(pool)
        .await?;
    }
    Ok(())
}

async fn activity_before_compaction(
    pool: &Pool,
    session: Uuid,
    mut through: i64,
    summary: &str,
) -> anyhow::Result<Option<(ActivityState, Option<String>, &'static str)>> {
    let mut found_summary = false;
    loop {
        let rows: Vec<(i64, Value)> = sqlx::query_as(
            "SELECT byte_offset, payload FROM events WHERE session_uuid = $1 \
             AND byte_offset <= $2 AND kind IN ('user', 'assistant', 'system') \
             ORDER BY byte_offset DESC LIMIT 64",
        )
        .bind(session)
        .bind(through)
        .fetch_all(pool)
        .await?;
        if rows.is_empty() {
            return Ok(None);
        }
        for (offset, payload) in rows {
            through = offset - 1;
            if super::canonical::claude_compaction_subtype(&payload) == Some("compact_summary")
                && first_message_text(&payload).as_deref() == Some(summary)
            {
                found_summary = true;
            }
            if let Some(transition) = claude_transition(&payload) {
                return Ok(found_summary.then_some(transition));
            }
        }
    }
}

/// Summary for an interactive tool call in an assistant record, if one
/// is present: Claude's plan-approval and question dialogs both block on
/// terminal input.
fn interactive_claude_tool(value: &Value) -> Option<String> {
    let content = value.get("message")?.get("content")?.as_array()?;
    content.iter().find_map(|item| {
        if item.get("type").and_then(Value::as_str) != Some("tool_use") {
            return None;
        }
        match item.get("name").and_then(Value::as_str) {
            Some("ExitPlanMode" | "exitPlanMode") => {
                Some("Plan ready for review in the terminal".to_string())
            }
            Some("AskUserQuestion") => Some(
                item.get("input")
                    .and_then(|input| input.get("questions"))
                    .and_then(Value::as_array)
                    .and_then(|questions| questions.first())
                    .and_then(|question| question.get("question"))
                    .and_then(Value::as_str)
                    .map(|question| format!("Question in the terminal: {question}"))
                    .unwrap_or_else(|| "Question awaiting an answer in the terminal".to_string()),
            ),
            _ => None,
        }
    })
}

fn codex_transition(value: &Value) -> Option<(ActivityState, Option<String>, &'static str)> {
    let outer = super::canonical::codex_record_kind(value).unwrap_or("");
    let payload = value.get("payload");
    let subtype = payload
        .and_then(|payload| payload.get("type"))
        .and_then(Value::as_str)
        .unwrap_or("");
    match (outer, subtype) {
        ("event_msg", "task_started" | "turn_started") => {
            Some((ActivityState::Working, None, "explicit"))
        }
        // An aborted turn (Esc, or the model-switch guard's interrupt)
        // ends the same way a completed one does: the harness is idle at
        // its prompt.
        ("event_msg", "task_complete" | "turn_complete" | "turn_aborted") => {
            Some((ActivityState::AwaitingPrompt, None, "explicit"))
        }
        // A user-input request blocks on a terminal selection. In
        // code-mode it hides inside an exec snippet, so match on the
        // call's source text as well as the direct tool name.
        ("response_item", "custom_tool_call" | "function_call") => {
            let payload = payload?;
            let name = payload.get("name").and_then(Value::as_str).unwrap_or("");
            let requests_input = name == "request_user_input"
                || (name == "exec"
                    && payload
                        .get("input")
                        .and_then(Value::as_str)
                        .is_some_and(|code| code.contains("request_user_input")));
            if requests_input {
                Some((
                    ActivityState::NeedsInput,
                    Some("Input requested in the terminal".to_string()),
                    "derived",
                ))
            } else {
                None
            }
        }
        // A tool output only exists once its call finished — for an
        // input request, that is the user having answered.
        ("response_item", "custom_tool_call_output" | "function_call_output") => {
            Some((ActivityState::Working, None, "derived"))
        }
        _ => None,
    }
}

fn first_message_text(value: &Value) -> Option<String> {
    let content = value.get("message")?.get("content")?;
    match content {
        Value::String(text) => non_empty_prefix(text),
        Value::Array(items) => items.iter().find_map(|item| {
            if item.get("type").and_then(Value::as_str) != Some("text") {
                return None;
            }
            item.get("text")
                .and_then(Value::as_str)
                .and_then(non_empty_prefix)
        }),
        _ => None,
    }
}

fn non_empty_prefix(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() {
        None
    } else {
        Some(value.chars().take(240).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn claude_plan_approval_needs_input() {
        let value = json!({
            "type": "assistant",
            "message": { "role": "assistant", "content": [
                { "type": "tool_use", "id": "t1", "name": "ExitPlanMode", "input": { "plan": "…" } }
            ]}
        });
        let (state, summary, confidence) = claude_transition(&value).expect("transition");
        assert_eq!(state, ActivityState::NeedsInput);
        assert!(summary.unwrap().contains("Plan ready"));
        assert_eq!(confidence, "derived");
    }

    #[test]
    fn claude_question_needs_input_with_question_text() {
        let value = json!({
            "type": "assistant",
            "message": { "role": "assistant", "content": [
                { "type": "tool_use", "id": "t1", "name": "AskUserQuestion",
                  "input": { "questions": [{ "question": "Which auth method?" }] } }
            ]}
        });
        let (state, summary, _) = claude_transition(&value).expect("transition");
        assert_eq!(state, ActivityState::NeedsInput);
        assert!(summary.unwrap().contains("Which auth method?"));
    }

    #[test]
    fn claude_ordinary_tool_use_is_not_needs_input() {
        let value = json!({
            "type": "assistant",
            "message": { "role": "assistant", "content": [
                { "type": "tool_use", "id": "t1", "name": "Bash", "input": { "command": "ls" } }
            ]}
        });
        assert!(claude_transition(&value).is_none());
    }

    #[test]
    fn claude_user_record_resolves_to_working() {
        let value = json!({
            "type": "user",
            "message": { "role": "user", "content": "approved, go ahead" }
        });
        let (state, _, _) = claude_transition(&value).expect("transition");
        assert_eq!(state, ActivityState::Working);
    }

    #[test]
    fn claude_compaction_preserves_idle_working_and_attention_states() {
        let records = [
            json!({"type":"system","subtype":"compact_boundary"}),
            json!({"type":"user","isCompactSummary":true,"turnOrigin":"human",
                "message":{"content":"summary"}}),
            json!({"type":"user","isMeta":true,"message":{"content":"context"}}),
            json!({"type":"system","subtype":"informational",
                "content":"Compacted while idle, before the prompt cache expired"}),
        ];
        for initial in [
            ActivityState::AwaitingPrompt,
            ActivityState::Working,
            ActivityState::NeedsInput,
            ActivityState::Blocked,
        ] {
            let mut state = initial;
            for record in &records {
                if let Some((next, _, _)) = claude_transition(record) {
                    state = next;
                }
            }
            assert_eq!(state, initial);
        }
        let result = json!({"type":"user","message":{"content":[
            {"type":"tool_result","tool_use_id":"call","content":"approved"}]}});
        assert_eq!(
            claude_transition(&result).unwrap().0,
            ActivityState::Working
        );
    }

    #[test]
    fn claude_turn_telemetry_resolves_to_awaiting_prompt() {
        for subtype in ["turn_duration", "stop_hook_summary"] {
            let value = json!({ "type": "system", "subtype": subtype });
            let (state, _, _) = claude_transition(&value).expect("transition");
            assert_eq!(state, ActivityState::AwaitingPrompt);
        }
        assert!(claude_transition(&json!({ "type": "system", "subtype": "other" })).is_none());
    }

    #[test]
    fn codex_code_mode_input_request_needs_input_and_output_resolves() {
        let call = json!({
            "type": "response_item",
            "payload": {
                "type": "custom_tool_call",
                "name": "exec",
                "call_id": "c1",
                "input": "const a = await tools.request_user_input({\"questions\":[]});",
            }
        });
        let (state, _, _) = codex_transition(&call).expect("transition");
        assert_eq!(state, ActivityState::NeedsInput);

        let output = json!({
            "type": "response_item",
            "payload": { "type": "custom_tool_call_output", "call_id": "c1", "output": "{}" }
        });
        let (state, _, _) = codex_transition(&output).expect("transition");
        assert_eq!(state, ActivityState::Working);
    }

    #[test]
    fn codex_turn_lifecycle_resolves_to_awaiting_prompt() {
        for subtype in ["task_complete", "turn_complete", "turn_aborted"] {
            let value = json!({
                "type": "event_msg",
                "payload": { "type": subtype, "turn_id": "t1", "reason": "interrupted" }
            });
            let (state, _, confidence) = codex_transition(&value).expect("transition");
            assert_eq!(state, ActivityState::AwaitingPrompt);
            assert_eq!(confidence, "explicit");
        }
    }

    #[test]
    fn codex_plain_exec_is_not_needs_input() {
        let call = json!({
            "type": "response_item",
            "payload": {
                "type": "custom_tool_call",
                "name": "exec",
                "call_id": "c1",
                "input": "const r = await tools.exec_command({\"cmd\":\"ls\"});",
            }
        });
        assert!(codex_transition(&call).is_none());
    }
}
