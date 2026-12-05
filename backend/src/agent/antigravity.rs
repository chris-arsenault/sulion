use std::ffi::OsString;
use std::time::Duration;

use serde::Deserialize;
use tokio::io::AsyncReadExt;
use uuid::Uuid;

use crate::activity::ActivityState;
use crate::correlate::{self, ControlRequest, CorrelateMsg};
use crate::db::Pool;

pub(super) fn configure_title(args: &mut Vec<OsString>) {
    let binary = super::binary_path();
    let command = format!(
        "'{}' antigravity-title",
        binary.to_string_lossy().replace('\'', "'\\''")
    );
    let settings = serde_json::json!({
        "title": { "type": "command", "command": command, "enabled": true }
    });
    args.extend(["--settings".into(), settings.to_string().into()]);
}

#[derive(Deserialize)]
struct TitlePayload {
    #[serde(default)]
    conversation_id: String,
    conversation_title: Option<String>,
    agent_state: Option<String>,
    #[serde(default)]
    tool_confirmation_pending: bool,
}

impl TitlePayload {
    fn activity(&self) -> (ActivityState, Option<&'static str>) {
        use ActivityState::*;
        if self.tool_confirmation_pending {
            return (NeedsInput, Some("Antigravity is waiting for tool approval"));
        }
        match self.agent_state.as_deref() {
            Some("idle") => (AwaitingPrompt, None),
            Some("working" | "thinking" | "tool_use") => (Working, None),
            Some("reviewing") => (NeedsInput, Some("Antigravity is waiting for review")),
            Some("authenticating") => (NeedsInput, Some("Sign in to Antigravity in the terminal")),
            Some("error") => (Blocked, Some("See the Antigravity terminal for the error")),
            _ => (Unknown, None),
        }
    }
}

pub async fn report_title() -> anyhow::Result<i32> {
    let mut bytes = Vec::new();
    tokio::io::stdin().read_to_end(&mut bytes).await?;
    let payload: TitlePayload = serde_json::from_slice(&bytes)?;
    println!(
        "{}",
        payload
            .conversation_title
            .as_deref()
            .unwrap_or("Antigravity")
    );

    let env = super::launcher_env()?;
    if let (Some(pty_id), Some(sock)) = (env.pty_id, env.correlate_sock.as_deref()) {
        let (activity, reason) = payload.activity();
        let request = ControlRequest::AntigravityStatus {
            session_uuid: Uuid::parse_str(&payload.conversation_id).ok(),
            activity,
            reason: reason.map(str::to_string),
        };
        let _ = tokio::time::timeout(
            Duration::from_millis(750),
            correlate::send_control(sock, pty_id, request),
        )
        .await;
    }
    Ok(0)
}

pub(crate) async fn apply_status(
    pool: &Pool,
    pty_id: Uuid,
    session_uuid: Option<Uuid>,
    activity: ActivityState,
    reason: Option<&str>,
) -> anyhow::Result<()> {
    let current: Option<(Option<Uuid>, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT p.current_session_uuid, a.state, a.reason \
           FROM pty_sessions p LEFT JOIN session_activity_state a ON a.pty_session_id = p.id \
          WHERE p.id = $1 AND p.state = 'live' AND p.agent_runtime_agent = 'antigravity' \
            AND p.agent_runtime_state IN ('starting', 'running')",
    )
    .bind(pty_id)
    .fetch_optional(pool)
    .await?;
    let Some((current_uuid, current_state, current_reason)) = current else {
        return Ok(());
    };
    if let Some(session_uuid) = session_uuid.filter(|uuid| Some(*uuid) != current_uuid) {
        correlate::apply(
            pool,
            &CorrelateMsg {
                pty_id,
                session_uuid,
                agent: super::AgentType::Antigravity.as_str().to_string(),
            },
        )
        .await?;
    }
    if current_state.as_deref() != Some(activity.as_str()) || current_reason.as_deref() != reason {
        crate::activity::set(pool, pty_id, activity, None, reason, "hook", "explicit").await?;
    }
    Ok(())
}
