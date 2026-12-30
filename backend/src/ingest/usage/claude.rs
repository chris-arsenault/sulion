use super::*;
use std::collections::{BTreeMap, HashMap};

/// A Claude response can be repeated with revised counts, even on another
/// day or model. Remove the previous committed receipts once per bucket and
/// charge only the last receipt of each response in this batch.
pub(super) async fn apply_batch(
    tx: &mut Transaction<'_, Postgres>,
    session_uuid: Uuid,
    mut receipts: Vec<Receipt>,
    mut total: Option<UsageUpdate>,
) -> sqlx::Result<()> {
    let mut latest = HashMap::new();
    let mut window = None;
    for (offset, time, u) in &receipts {
        window = u.model_context_window.or(window);
        if let Some(id) = &u.message_id {
            latest.insert(id.clone(), (*offset, time.date_naive(), u.model.clone()));
        }
    }
    let first = receipts[0].0;
    receipts.retain(|(offset, _, u)| {
        u.message_id
            .as_ref()
            .is_none_or(|id| latest[id].0 == *offset)
    });
    receipts.last_mut().unwrap().2.model_context_window = window;
    let mut moved = false;
    let mut changed_day = false;
    let mut old = BTreeMap::new();
    if total.is_some() && !latest.is_empty() {
        let prior: Vec<(DateTime<Utc>, Value)> = sqlx::query_as(
            "SELECT DISTINCT ON (payload #>> '{message,id}') timestamp, payload
             FROM events WHERE session_uuid=$1 AND agent='claude-code' AND kind='assistant'
               AND payload #>> '{message,id}' = ANY($2::text[]) AND byte_offset < $3
               AND jsonb_typeof(COALESCE(payload #> '{message,usage}', payload->'usage'))='object'
             ORDER BY payload #>> '{message,id}', byte_offset DESC",
        )
        .bind(session_uuid)
        .bind(latest.keys().collect::<Vec<_>>())
        .bind(first)
        .fetch_all(&mut **tx)
        .await?;
        for (time, value) in prior {
            let Some(u) = extract_claude_usage(&value) else {
                continue;
            };
            let Some((_, date, model)) = u.message_id.as_ref().and_then(|id| latest.get(id)) else {
                continue;
            };
            changed_day |= *date != time.date_naive();
            moved |= *model != u.model;
            let day = (time.date_naive(), u.model.clone());
            old.entry(day)
                .and_modify(|sum| records::accumulate(sum, &u, false))
                .or_insert(u);
        }
    }
    for ((date, model), previous) in old {
        let total = total.as_mut().unwrap();
        total.input_tokens -= previous.input_tokens;
        total.cached_input_tokens -= previous.cached_input_tokens;
        total.cache_write_input_tokens -= previous.cache_write_input_tokens;
        total.cache_write_1h_input_tokens -= previous.cache_write_1h_input_tokens;
        total.output_tokens -= previous.output_tokens;
        total.reasoning_output_tokens -= previous.reasoning_output_tokens;
        total.total_tokens -= previous.total_tokens;
        sqlx::query(
            "UPDATE agent_model_usage_daily SET \
               input_tokens=input_tokens-$4, cached_input_tokens=cached_input_tokens-$5, \
               cache_write_input_tokens=cache_write_input_tokens-$6, \
               cache_write_1h_input_tokens=cache_write_1h_input_tokens-$7, \
               output_tokens=output_tokens-$8, updated_at=NOW() \
             WHERE session_uuid=$1 AND day=$2 AND model=$3",
        )
        .bind(session_uuid)
        .bind(date)
        .bind(model.as_deref().unwrap_or("(unknown model)"))
        .bind(previous.input_tokens)
        .bind(previous.cached_input_tokens)
        .bind(previous.cache_write_input_tokens)
        .bind(previous.cache_write_1h_input_tokens)
        .bind(previous.output_tokens)
        .execute(&mut **tx)
        .await?;
    }

    let mut replay = records::Replay::new(total, false);
    for (offset, time, usage) in receipts {
        replay.apply(offset, time, usage, false);
    }
    replay
        .persist(tx, session_uuid, TranscriptSource::ClaudeCode)
        .await?;
    if moved || changed_day {
        // Remove a bucket whose only response moved to another day/model.
        // Zero-token receipts still retain their bucket when they exist.
        sqlx::query(
                "WITH receipts AS (SELECT DISTINCT ON (COALESCE(payload #>> '{message,id}',byte_offset::TEXT)) \
                    timestamp,payload FROM events WHERE session_uuid=$1 AND agent='claude-code' \
                    AND kind='assistant' AND jsonb_typeof(COALESCE(payload #> '{message,usage}',payload->'usage'))='object' \
                    ORDER BY COALESCE(payload #>> '{message,id}',byte_offset::TEXT),byte_offset DESC) \
                 DELETE FROM agent_model_usage_daily d WHERE d.session_uuid=$1 AND NOT EXISTS \
                    (SELECT 1 FROM receipts r WHERE (r.timestamp AT TIME ZONE 'UTC')::DATE=d.day \
                     AND COALESCE(r.payload #>> '{message,model}','(unknown model)')=d.model)",
            ).bind(session_uuid).execute(&mut **tx).await?;
    }
    if changed_day {
        rebuild_daily_snapshots(tx, session_uuid).await?;
    }
    Ok(())
}

async fn rebuild_daily_snapshots(
    tx: &mut Transaction<'_, Postgres>,
    session: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM agent_usage_daily WHERE session_uuid=$1")
        .bind(session)
        .execute(&mut **tx)
        .await?;
    sqlx::query(
        "INSERT INTO agent_usage_daily \
         (day,session_uuid,agent,input_tokens,cached_input_tokens,cache_write_input_tokens, \
          cache_write_1h_input_tokens,output_tokens,reasoning_output_tokens,total_tokens) \
         SELECT day,$1,'claude-code',SUM(input) OVER w,SUM(cached) OVER w, \
            SUM(writes) OVER w,SUM(hour_writes) OVER w,SUM(output) OVER w,0, \
            SUM(input+cached+writes+hour_writes+output) OVER w \
         FROM (SELECT day,SUM(input_tokens) AS input,SUM(cached_input_tokens) AS cached, \
            SUM(cache_write_input_tokens) AS writes,SUM(cache_write_1h_input_tokens) AS hour_writes, \
            SUM(output_tokens) AS output FROM agent_model_usage_daily \
            WHERE session_uuid=$1 GROUP BY day) daily \
         WINDOW w AS (ORDER BY day ROWS UNBOUNDED PRECEDING)",
    ).bind(session).execute(&mut **tx).await?;
    Ok(())
}
