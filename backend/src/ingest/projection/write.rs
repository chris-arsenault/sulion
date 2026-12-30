//! The single timeline writer. Each batch locks the session's state row,
//! feeds the next events after its cursor through the reducer, and commits
//! what they changed with the advanced cursor. A rebuild is the same loop
//! from an emptied projection.

use anyhow::Context;
use chrono::{DateTime, Utc};
use sqlx::{FromRow, Postgres, QueryBuilder, Transaction};
use uuid::Uuid;

use crate::db::Pool;
use crate::ingest::column;
use crate::ingest::timeline::reduce::{Changes, OpRow, Reducer, SessionState};
use crate::ingest::timeline::{load_session_events, SessionEventFilter, TimelineItem};

use super::load_file_touch_context;
use super::store::PgBackend;

/// Reducer rules the stored rows were built with. A session below it is
/// rebuilt from its canonical events before it takes new ones.
pub const REDUCER_VERSION: i32 = 2;

/// Events applied per transaction.
pub const BATCH_EVENTS: i64 = 500;

#[derive(Debug, Default, Clone, Copy)]
pub struct BatchOutcome {
    pub events: usize,
    /// More events were waiting when the batch closed.
    pub more: bool,
}

/// A purged session's `timeline_turns` rows are its digest, the only record
/// it has left; its `events` are gone. Every write entry point checks this
/// first, because projecting from zero events would delete the digest.
async fn session_is_purged(pool: &Pool, session_uuid: Uuid) -> anyhow::Result<bool> {
    let purged: Option<bool> = sqlx::query_scalar(
        "SELECT purged_at IS NOT NULL FROM claude_sessions WHERE session_uuid = $1",
    )
    .bind(session_uuid)
    .fetch_optional(pool)
    .await
    .context("check purged state before projection")?;
    Ok(purged.unwrap_or(false))
}

#[derive(FromRow)]
struct StateRow {
    revision: i64,
    projected_through: i64,
    projection_version: i32,
    next_turn_ord: i32,
    current_main_turn_id: Option<i64>,
    current_sidechain_turn_id: Option<i64>,
    codex_input_total: Option<i64>,
    codex_output_total: Option<i64>,
    total_event_count: i64,
    turn_count: i64,
    latest_turn_id: Option<i64>,
    latest_event_at: Option<DateTime<Utc>>,
    reconcile_sources: bool,
}

impl StateRow {
    fn state(&self) -> SessionState {
        SessionState {
            projected_through: self.projected_through,
            next_turn_ord: self.next_turn_ord,
            current_main: self.current_main_turn_id,
            current_sidechain: self.current_sidechain_turn_id,
            codex_input_total: self.codex_input_total,
            codex_output_total: self.codex_output_total,
            total_event_count: self.total_event_count,
            turn_count: self.turn_count,
            latest_turn_id: self.latest_turn_id,
            latest_event_at: self.latest_event_at,
        }
    }

    fn cleared(revision: i64) -> Self {
        let state = SessionState::default();
        Self {
            revision,
            projected_through: state.projected_through,
            projection_version: REDUCER_VERSION,
            next_turn_ord: 0,
            current_main_turn_id: None,
            current_sidechain_turn_id: None,
            codex_input_total: None,
            codex_output_total: None,
            total_event_count: 0,
            turn_count: 0,
            latest_turn_id: None,
            latest_event_at: None,
            reconcile_sources: true,
        }
    }
}

/// Apply up to `budget` events after the session's cursor.
pub async fn project_batch(
    pool: &Pool,
    session_uuid: Uuid,
    budget: i64,
) -> anyhow::Result<BatchOutcome> {
    if session_is_purged(pool, session_uuid).await? {
        return Ok(BatchOutcome::default());
    }
    let mut tx = pool.begin().await.context("begin projection batch")?;
    sqlx::query(
        "INSERT INTO timeline_session_state (session_uuid) VALUES ($1) ON CONFLICT DO NOTHING",
    )
    .bind(session_uuid)
    .execute(&mut *tx)
    .await
    .context("ensure timeline session state")?;
    let mut row: StateRow = sqlx::query_as(
        "SELECT revision, projected_through, projection_version, next_turn_ord, \
                current_main_turn_id, current_sidechain_turn_id, codex_input_total, \
                codex_output_total, total_event_count, turn_count, latest_turn_id, \
                latest_event_at, reconcile_sources \
           FROM timeline_session_state WHERE session_uuid = $1 FOR UPDATE",
    )
    .bind(session_uuid)
    .fetch_one(&mut *tx)
    .await
    .context("lock timeline session state")?;

    if row.projection_version != REDUCER_VERSION {
        sqlx::query("UPDATE timeline_session_state SET generation = gen_random_uuid() WHERE session_uuid = $1")
            .bind(session_uuid)
            .execute(&mut *tx)
            .await?;
        for table in ["timeline_turns", "timeline_message_usage"] {
            // Items, operations and file touches cascade from their turn.
            sqlx::query(&format!("DELETE FROM {table} WHERE session_uuid = $1"))
                .bind(session_uuid)
                .execute(&mut *tx)
                .await
                .with_context(|| format!("clear {table}"))?;
        }
        row = StateRow::cleared(row.revision + 1);
        write_state(&mut tx, session_uuid, &row.state(), &row).await?;
    }

    let events = load_session_events(
        pool,
        session_uuid,
        &SessionEventFilter {
            after: Some(row.projected_through),
            limit: Some(budget),
            kind: None,
        },
    )
    .await
    .context("load projection batch events")?;
    let applied = events.len();
    let more = applied as i64 >= budget;

    if applied > 0 {
        let file_context = load_file_touch_context(pool, session_uuid).await?;
        let child_of = claude_subagent_parent(&mut tx, session_uuid).await?;
        let backend = PgBackend::for_batch(tx, session_uuid, &events).await?;
        let mut reducer = Reducer::new(backend, session_uuid, row.state(), file_context, child_of);
        for event in events {
            reducer.apply(event).await?;
        }
        let (backend, changes) = reducer.into_changes();
        tx = backend.tx;
        if !changes.is_empty() {
            row.revision += 1;
        }
        persist(&mut tx, session_uuid, &changes).await?;
        write_state(&mut tx, session_uuid, &changes.state, &row).await?;
    }

    if !more && row.reconcile_sources {
        reconcile_operation_sources(&mut tx, session_uuid).await?;
        sqlx::query(
            "UPDATE timeline_session_state SET reconcile_sources = FALSE WHERE session_uuid = $1",
        )
        .bind(session_uuid)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await.context("commit projection batch")?;
    Ok(BatchOutcome {
        events: applied,
        more,
    })
}

/// Apply every waiting event.
pub async fn project_until_caught_up(pool: &Pool, session_uuid: Uuid) -> anyhow::Result<usize> {
    let mut total = 0;
    loop {
        let outcome = project_batch(pool, session_uuid, BATCH_EVENTS).await?;
        total += outcome.events;
        if !outcome.more {
            return Ok(total);
        }
    }
}

/// Ask for the session to be rebuilt from its canonical events on its next
/// batch. Used when events were inserted behind the cursor.
async fn request_rebuild(pool: &Pool, session_uuid: Uuid) -> anyhow::Result<()> {
    sqlx::query("UPDATE timeline_session_state SET projection_version = 0 WHERE session_uuid = $1")
        .bind(session_uuid)
        .execute(pool)
        .await
        .context("request timeline rebuild")?;
    Ok(())
}

/// Rebuild the session from its canonical events. Returns its turn count.
pub async fn rebuild_session_projection(pool: &Pool, session_uuid: Uuid) -> anyhow::Result<usize> {
    if session_is_purged(pool, session_uuid).await? {
        return Ok(0);
    }
    request_rebuild(pool, session_uuid).await?;
    project_until_caught_up(pool, session_uuid).await?;
    let turns: Option<i64> =
        sqlx::query_scalar("SELECT turn_count FROM timeline_session_state WHERE session_uuid = $1")
            .bind(session_uuid)
            .fetch_optional(pool)
            .await?;
    Ok(turns.unwrap_or(0) as usize)
}

/// Rebuild only retained sessions affected by conversation classification changes.
pub async fn backfill_conversation_events(
    pool: &Pool,
    job: Option<&crate::ingest::jobs::JobHandle>,
    previous_version: i32,
) -> anyhow::Result<usize> {
    let sessions: Vec<Uuid> = sqlx::query_scalar(
        "SELECT cs.session_uuid FROM claude_sessions cs \
         WHERE cs.purged_at IS NULL AND EXISTS ( \
             SELECT 1 FROM events e WHERE e.session_uuid = cs.session_uuid AND ( \
                 (e.kind = 'item_completed' AND e.agent = 'codex' AND e.subtype = 'async_agent_message') \
                 OR ($1 < 17 AND ( \
                 e.kind IN ('api-request', 'api-request-blob', 'inter_agent_communication_metadata') \
                 OR (e.agent = 'codex' AND e.subtype = 'agent_message') \
                 OR ($1 < 16 AND e.agent = 'claude-code' AND ( \
                     e.payload ->> 'isCompactSummary' = 'true' \
                     OR e.payload ->> 'subtype' = 'compact_boundary')) \
                 OR (e.speaker = 'user' AND e.is_meta) \
                 OR (COALESCE(e.speaker, CASE \
                         WHEN e.kind IN ('user', 'assistant', 'system', 'summary') THEN e.kind \
                         ELSE 'other' END) = 'other' \
                     AND (e.is_meta OR NOT EXISTS (SELECT 1 FROM event_blocks b \
                         WHERE b.session_uuid = e.session_uuid AND b.byte_offset = e.byte_offset))) \
             ))) \
         ) ORDER BY cs.started_at DESC, cs.session_uuid",
    )
    .bind(previous_version)
    .fetch_all(pool)
    .await?;
    if let Some(job) = job {
        job.set_total(sessions.len() as i64).await;
    }
    for session in &sessions {
        rebuild_session_projection(pool, *session).await?;
        if let Some(job) = job {
            job.advance(Some(&session.to_string())).await;
        }
    }
    Ok(sessions.len())
}

/// Rebuild every retained session from its canonical events, most recently
/// active first. Each is marked up front, so the live ingester rebuilds a
/// session that receives events before this pass reaches it, and this pass
/// then only catches it up.
pub async fn backfill_timeline_projection(
    pool: &Pool,
    job: Option<&crate::ingest::jobs::JobHandle>,
) -> anyhow::Result<usize> {
    sqlx::query(
        "UPDATE timeline_session_state s SET projection_version = 0 \
           FROM claude_sessions cs \
          WHERE cs.session_uuid = s.session_uuid AND cs.purged_at IS NULL",
    )
    .execute(pool)
    .await
    .context("mark sessions for timeline rebuild")?;
    let sessions: Vec<(Uuid,)> = sqlx::query_as(
        "SELECT cs.session_uuid \
           FROM claude_sessions cs \
           LEFT JOIN timeline_session_state s ON s.session_uuid = cs.session_uuid \
          WHERE cs.purged_at IS NULL \
            AND COALESCE(s.projection_version, 0) <> $1 \
            AND EXISTS (SELECT 1 FROM events e WHERE e.session_uuid = cs.session_uuid) \
          ORDER BY s.latest_event_at DESC NULLS LAST, cs.started_at DESC, cs.session_uuid",
    )
    .bind(REDUCER_VERSION)
    .fetch_all(pool)
    .await
    .context("list sessions requiring timeline projection rebuild")?;

    if let Some(job) = job {
        job.set_total(sessions.len() as i64).await;
    }
    for (session_uuid,) in &sessions {
        project_until_caught_up(pool, *session_uuid).await?;
        if let Some(job) = job {
            job.advance(Some(&session_uuid.to_string())).await;
        }
    }
    Ok(sessions.len())
}

/// The session's timeline is built by this reducer version and has applied
/// every stored event. A session with no events has nothing to project.
pub async fn session_projection_current(
    tx: &mut Transaction<'_, Postgres>,
    session_uuid: Uuid,
) -> anyhow::Result<bool> {
    sqlx::query_scalar(
        "SELECT NOT EXISTS (SELECT 1 FROM events WHERE session_uuid = $1) \
             OR EXISTS ( \
                SELECT 1 FROM timeline_session_state s \
                 WHERE s.session_uuid = $1 AND s.projection_version = $2 \
                   AND s.projected_through >= \
                       (SELECT MAX(byte_offset) FROM events WHERE session_uuid = $1))",
    )
    .bind(session_uuid)
    .bind(REDUCER_VERSION)
    .fetch_one(&mut **tx)
    .await
    .context("check session timeline is current")
}

/// Write each turn's digest into `timeline_turns.markdown`, composed from its
/// items and operations. The archive purge calls this before it deletes
/// them; live turns compose the digest on read instead.
pub async fn store_turn_digests(
    tx: &mut Transaction<'_, Postgres>,
    session_uuid: Uuid,
) -> anyhow::Result<u64> {
    let turns: Vec<(i64, Option<String>)> = sqlx::query_as(
        "SELECT turn_id, user_prompt_text FROM timeline_turns \
          WHERE session_uuid = $1 AND markdown = ''",
    )
    .bind(session_uuid)
    .fetch_all(&mut **tx)
    .await
    .context("load turns without a digest")?;
    let mut stored = 0;
    for (turn_id, user_prompt_text) in turns {
        let rows: Vec<(i64, serde_json::Value)> = sqlx::query_as(
            "SELECT byte_offset, body FROM timeline_items \
              WHERE session_uuid = $1 AND turn_id = $2 ORDER BY byte_offset",
        )
        .bind(session_uuid)
        .bind(turn_id)
        .fetch_all(&mut **tx)
        .await?;
        let items: Vec<TimelineItem> = rows
            .into_iter()
            .map(|(offset, body)| {
                Ok(TimelineItem {
                    timestamp: None,
                    offset,
                    chunk: serde_json::from_value(body)?,
                })
            })
            .collect::<anyhow::Result<_>>()
            .context("decode timeline items")?;
        let operations: Vec<super::ProjectedOperationRow> = sqlx::query_as(
            "SELECT turn_id, operation_ord, pair_id, name, raw_name, operation_type, \
                    operation_category, input, result_content, result_payload, result_is_error, \
                    is_error, is_pending \
               FROM timeline_operations \
              WHERE session_uuid = $1 AND turn_id = $2 ORDER BY operation_ord",
        )
        .bind(session_uuid)
        .bind(turn_id)
        .fetch_all(&mut **tx)
        .await?;
        let mut touches = std::collections::HashMap::new();
        let pairs: Vec<_> = operations
            .into_iter()
            .map(|row| super::build_operation_pair(row, &mut touches))
            .collect::<anyhow::Result<_>>()?;
        let markdown = crate::ingest::timeline::compose_turn_markdown(
            user_prompt_text.as_deref(),
            &items,
            &pairs,
        );
        stored += sqlx::query(
            "UPDATE timeline_turns SET markdown = $3 WHERE session_uuid = $1 AND turn_id = $2",
        )
        .bind(session_uuid)
        .bind(turn_id)
        .bind(markdown)
        .execute(&mut **tx)
        .await?
        .rows_affected();
    }
    Ok(stored)
}

/// A Claude subagent transcript links its events to the spawning call in
/// its parent. Other child relations, such as a compaction continuation,
/// share `parent_session_uuid` but spawn nothing.
async fn claude_subagent_parent(
    tx: &mut Transaction<'_, Postgres>,
    session_uuid: Uuid,
) -> anyhow::Result<Option<Uuid>> {
    let row: Option<(Option<Uuid>, Option<String>)> = sqlx::query_as(
        "SELECT cs.parent_session_uuid, i.file_path \
           FROM claude_sessions cs \
           LEFT JOIN ingester_state i ON i.session_uuid = cs.session_uuid \
          WHERE cs.session_uuid = $1 AND cs.agent = 'claude-code'",
    )
    .bind(session_uuid)
    .fetch_optional(&mut **tx)
    .await
    .context("load subagent parent")?;
    Ok(row.and_then(|(parent, path)| {
        parent.filter(|_| path.is_some_and(|path| path.contains("/subagents/agent-")))
    }))
}

async fn write_state(
    tx: &mut Transaction<'_, Postgres>,
    session_uuid: Uuid,
    state: &SessionState,
    row: &StateRow,
) -> anyhow::Result<()> {
    sqlx::query(
        "UPDATE timeline_session_state SET \
             revision = $2, projected_through = $3, projection_version = $4, next_turn_ord = $5, \
             current_main_turn_id = $6, current_sidechain_turn_id = $7, \
             codex_input_total = $8, codex_output_total = $9, total_event_count = $10, \
             turn_count = $11, latest_turn_id = $12, latest_event_at = $13, \
             reconcile_sources = $14, updated_at = NOW() \
         WHERE session_uuid = $1",
    )
    .bind(session_uuid)
    .bind(row.revision)
    .bind(state.projected_through)
    .bind(row.projection_version)
    .bind(state.next_turn_ord)
    .bind(state.current_main)
    .bind(state.current_sidechain)
    .bind(state.codex_input_total)
    .bind(state.codex_output_total)
    .bind(state.total_event_count)
    .bind(state.turn_count)
    .bind(state.latest_turn_id)
    .bind(state.latest_event_at)
    .bind(row.reconcile_sources)
    .execute(&mut **tx)
    .await
    .context("write timeline session state")?;
    Ok(())
}

// ── persistence ──────────────────────────────────────────────────────────

async fn persist(
    tx: &mut Transaction<'_, Postgres>,
    session_uuid: Uuid,
    changes: &Changes,
) -> anyhow::Result<()> {
    for chunk in changes.turns.chunks(1000) {
        let mut query = QueryBuilder::new(
            "INSERT INTO timeline_turns \
             (session_uuid, turn_id, turn_ord, is_sidechain_turn, preview, user_prompt_text, \
              prompt_event_uuid, start_timestamp, end_timestamp, duration_ms, event_count, \
              operation_count, thinking_count, has_errors, markdown, input_tokens, output_tokens, \
              usage_baseline_input, usage_baseline_output) ",
        );
        query.push_values(chunk, |mut row, turn| {
            row.push_bind(session_uuid)
                .push_bind(turn.turn_id)
                .push_bind(turn.turn_ord)
                .push_bind(turn.is_sidechain)
                .push_bind(&turn.preview)
                .push_bind(turn.user_prompt_text.as_deref())
                .push_bind(turn.prompt_event_uuid.as_deref())
                .push_bind(turn.start_timestamp)
                .push_bind(turn.end_timestamp)
                .push_bind(turn.duration_ms)
                .push_bind(turn.event_count)
                .push_bind(turn.operation_count)
                .push_bind(turn.thinking_count)
                .push_bind(turn.has_errors)
                .push_bind("")
                .push_bind(turn.input_tokens)
                .push_bind(turn.output_tokens)
                .push_bind(turn.usage_baseline_input)
                .push_bind(turn.usage_baseline_output);
        });
        query.push(
            " ON CONFLICT (session_uuid, turn_id) DO UPDATE SET \
             preview = EXCLUDED.preview, \
             end_timestamp = EXCLUDED.end_timestamp, \
             duration_ms = EXCLUDED.duration_ms, \
             event_count = EXCLUDED.event_count, \
             operation_count = EXCLUDED.operation_count, \
             thinking_count = EXCLUDED.thinking_count, \
             has_errors = EXCLUDED.has_errors, \
             input_tokens = EXCLUDED.input_tokens, \
             output_tokens = EXCLUDED.output_tokens",
        );
        query
            .build()
            .persistent(false)
            .execute(&mut **tx)
            .await
            .context("upsert timeline turns")?;
    }
    for chunk in changes.items.chunks(1000) {
        let mut query = QueryBuilder::new(
            "INSERT INTO timeline_items (session_uuid, turn_id, byte_offset, body) ",
        );
        query.push_values(chunk, |mut row, (turn_id, offset, item)| {
            row.push_bind(session_uuid)
                .push_bind(turn_id)
                .push_bind(offset)
                .push_bind(sqlx::types::Json(item));
        });
        query.push(" ON CONFLICT DO NOTHING");
        query
            .build()
            .persistent(false)
            .execute(&mut **tx)
            .await
            .context("insert timeline items")?;
    }
    persist_operations(tx, session_uuid, changes).await?;
    for chunk in changes.usage.chunks(1000) {
        let mut query = QueryBuilder::new(
            "INSERT INTO timeline_message_usage \
                 (session_uuid, message_id, turn_id, input_tokens, output_tokens) ",
        );
        query.push_values(chunk, |mut row, (message_id, usage)| {
            row.push_bind(session_uuid)
                .push_bind(message_id)
                .push_bind(usage.turn_id)
                .push_bind(usage.input_tokens)
                .push_bind(usage.output_tokens);
        });
        query.push(
            " ON CONFLICT (session_uuid, message_id) DO UPDATE SET \
                 turn_id = EXCLUDED.turn_id, input_tokens = EXCLUDED.input_tokens, \
                 output_tokens = EXCLUDED.output_tokens",
        );
        query
            .build()
            .persistent(false)
            .execute(&mut **tx)
            .await
            .context("record response usage")?;
    }
    for chunk in changes.links.chunks(1000) {
        let mut query = QueryBuilder::new(
            "INSERT INTO timeline_child_links \
                 (session_uuid, pair_id, child_session_uuid, child_turn_id) ",
        );
        query.push_values(chunk, |mut row, link| {
            row.push_bind(link.session_uuid)
                .push_bind(&link.pair_id)
                .push_bind(link.child_session_uuid)
                .push_bind(link.child_turn_id);
        });
        query.push(" ON CONFLICT DO NOTHING");
        query
            .build()
            .persistent(false)
            .execute(&mut **tx)
            .await
            .context("record child links")?;
    }

    Ok(())
}

async fn persist_operations(
    tx: &mut Transaction<'_, Postgres>,
    session_uuid: Uuid,
    changes: &Changes,
) -> anyhow::Result<()> {
    for chunk in changes.new_ops.chunks(1000) {
        let mut query = QueryBuilder::new(
            "INSERT INTO timeline_operations \
             (session_uuid, turn_id, operation_ord, pair_id, name, raw_name, operation_type, \
              operation_category, input, result_content, result_payload, result_is_error, \
              is_error, is_pending, call_offset, call_at, changed_at, call_error, running_cell, \
              finished_at) ",
        );
        query.push_values(chunk, |mut row, op| {
            row.push_bind(session_uuid)
                .push_bind(op.turn_id)
                .push_bind(op.operation_ord)
                .push_bind(&op.pair_id)
                .push_bind(&op.name)
                .push_bind(op.raw_name.as_deref())
                .push_bind(op.operation_type.as_deref())
                .push_bind(op.category.map(|c| c.as_str()))
                .push_bind(op.input.as_ref())
                .push_bind(op.result_content.as_deref())
                .push_bind(op.result_payload.as_ref())
                .push_bind(op.result_is_error)
                .push_bind(op.is_error)
                .push_bind(op.is_pending)
                .push_bind(op.call_offset)
                .push_bind(op.call_at)
                .push_bind(op.changed_at)
                .push_bind(op.call_error)
                .push_bind(op.running_cell.as_deref())
                .push_bind(op.finished_at);
        });
        query
            .build()
            .persistent(false)
            .execute(&mut **tx)
            .await
            .context("insert timeline operations")?;
    }
    if !changes.updated_ops.is_empty() {
        update_operations(tx, session_uuid, &changes.updated_ops).await?;
    }
    let operations: Vec<_> = changes
        .new_ops
        .iter()
        .chain(changes.updated_ops.iter().map(|(op, _)| op))
        .collect();
    if !operations.is_empty() {
        refresh_operation_sources(tx, session_uuid, &operations).await?;
    }
    if !changes.touches.is_empty() {
        replace_file_touches(tx, session_uuid, changes).await?;
    }
    Ok(())
}

async fn update_operations(
    tx: &mut Transaction<'_, Postgres>,
    session_uuid: Uuid,
    updates: &[(OpRow, bool)],
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE timeline_operations op SET
             input = CASE WHEN u.input_changed THEN u.input ELSE op.input END,
             result_content = u.content, result_payload = u.payload, result_is_error = u.failed,
             is_error = u.is_error, is_pending = u.pending, changed_at = u.changed_at,
             call_error = u.call_error, running_cell = u.cell, finished_at = u.finished
         FROM UNNEST($2::bigint[], $3::int[], $4::bool[], $5::jsonb[], $6::text[], $7::jsonb[],
              $8::bool[], $9::bool[], $10::bool[], $11::bigint[], $12::bool[], $13::text[], $14::timestamptz[])
              AS u(turn_id, ord, input_changed, input, content, payload, failed, is_error,
                   pending, changed_at, call_error, cell, finished)
         WHERE op.session_uuid = $1 AND op.turn_id = u.turn_id AND op.operation_ord = u.ord",
    )
    .bind(session_uuid)
    .bind(column(updates, |(op, _)| op.turn_id))
    .bind(column(updates, |(op, _)| op.operation_ord))
    .bind(column(updates, |(_, changed)| *changed))
    .bind(column(updates, |(op, _)| op.input.as_ref()))
    .bind(column(updates, |(op, _)| op.result_content.as_deref()))
    .bind(column(updates, |(op, _)| op.result_payload.as_ref()))
    .bind(column(updates, |(op, _)| op.result_is_error))
    .bind(column(updates, |(op, _)| op.is_error))
    .bind(column(updates, |(op, _)| op.is_pending))
    .bind(column(updates, |(op, _)| op.changed_at))
    .bind(column(updates, |(op, _)| op.call_error))
    .bind(column(updates, |(op, _)| op.running_cell.as_deref()))
    .bind(column(updates, |(op, _)| op.finished_at))
    .execute(&mut **tx)
    .await?;
    Ok(())
}

const TOUCHES_PER_OPERATION: usize = 1024;

async fn replace_file_touches(
    tx: &mut Transaction<'_, Postgres>,
    session_uuid: Uuid,
    changes: &Changes,
) -> sqlx::Result<()> {
    sqlx::query(
        "DELETE FROM timeline_file_touches t USING UNNEST($2::bigint[], $3::int[]) AS u(turn_id,ord)
          WHERE session_uuid = $1 AND t.turn_id = u.turn_id AND t.operation_ord = u.ord")
        .bind(session_uuid)
        .bind(column(&changes.touches, |r| r.0))
        .bind(column(&changes.touches, |r| r.1))
        .execute(&mut **tx).await?;
    let rows: Vec<_> = changes
        .touches
        .iter()
        .flat_map(|(turn, ord, touches)| {
            touches
                .iter()
                .take(TOUCHES_PER_OPERATION)
                .enumerate()
                .map(move |(i, t)| (turn, ord, i, t))
        })
        .collect();
    for chunk in rows.chunks(1000) {
        let mut query = QueryBuilder::new(
            "INSERT INTO timeline_file_touches
                 (session_uuid, turn_id, touch_ord, operation_ord, repo_name, repo_rel_path,
                  touch_kind, is_write) ",
        );
        query.push_values(chunk, |mut row, (turn, ord, index, touch)| {
            row.push_bind(session_uuid)
                .push_bind(**turn)
                .push_bind(**ord * TOUCHES_PER_OPERATION as i32 + *index as i32)
                .push_bind(**ord)
                .push_bind(&touch.repo)
                .push_bind(&touch.path)
                .push_bind(&touch.touch_kind)
                .push_bind(touch.is_write);
        });
        query.build().persistent(false).execute(&mut **tx).await?;
    }
    Ok(())
}

/// Form and hash the same call/result text for every changed operation in one pass.
async fn refresh_operation_sources(
    tx: &mut Transaction<'_, Postgres>,
    session_uuid: Uuid,
    operations: &[&OpRow],
) -> anyhow::Result<()> {
    sqlx::query(
        "WITH texts AS (
         SELECT turn_id, operation_ord, result_is_error OR is_error AS failed,
             CASE \
               WHEN input IS NOT NULL \
                AND length(trim(concat_ws(' ', name, raw_name, operation_type, operation_category, input::TEXT))) > 0 \
               THEN concat_ws(' ', name, raw_name, operation_type, operation_category, left(input::TEXT, 300)) \
             END AS call_text, \
             CASE \
               WHEN (result_content IS NOT NULL OR result_payload IS NOT NULL OR result_is_error OR is_error) \
                AND length(trim(concat_ws(' ', name, result_content, result_payload::TEXT))) > 0 \
                AND (result_is_error OR is_error OR name = 'agent') \
               THEN CASE \
                      WHEN result_is_error OR is_error \
                      THEN left(concat_ws(' ', name, result_content, result_payload::TEXT), 1000) \
                      ELSE concat_ws(' ', name, result_content, result_payload::TEXT) \
                    END \
             END AS result_text
         FROM timeline_operations
         JOIN UNNEST($2::bigint[], $3::int[]) AS u(turn_id,operation_ord) USING(turn_id,operation_ord)
         WHERE session_uuid = $1
        ), changed_source AS (
         INSERT INTO retrieval_embedding_sources
            (source_family, source_kind, source_key, session_uuid, turn_id, operation_ord,
             content_hash, index_status, index_error, last_seen_at, dirty_at, deleted_at, updated_at)
         SELECT family, kind, concat_ws(':','operation',$1::uuid,turn_id,operation_ord,suffix),
                $1,turn_id,operation_ord,encode(sha256(convert_to(body,'UTF8')),'hex'),
                'pending',NULL,NOW(),NOW(),NULL,NOW()
         FROM texts CROSS JOIN LATERAL (VALUES
           ('operation_call','tool_call','call',call_text),
           ('operation_result',CASE WHEN failed THEN 'tool_error' ELSE 'tool_result' END,'result',result_text)
         ) src(family,kind,suffix,body)
         WHERE body IS NOT NULL
             ON CONFLICT (source_key) DO UPDATE SET \
                 source_family = EXCLUDED.source_family, \
                 source_kind = EXCLUDED.source_kind, \
                 session_uuid = EXCLUDED.session_uuid, \
                 byte_offset = NULL, \
                 block_ord = NULL, \
                 turn_id = EXCLUDED.turn_id, \
                 operation_ord = EXCLUDED.operation_ord, \
                 content_hash = EXCLUDED.content_hash, \
                 index_status = 'pending', \
                 index_error = NULL, \
                 last_seen_at = NOW(), \
                 dirty_at = NOW(), \
                 deleted_at = NULL, \
                 updated_at = NOW() \
             WHERE retrieval_embedding_sources.source_family IS DISTINCT FROM EXCLUDED.source_family \
                OR retrieval_embedding_sources.source_kind IS DISTINCT FROM EXCLUDED.source_kind \
                OR retrieval_embedding_sources.session_uuid IS DISTINCT FROM EXCLUDED.session_uuid \
                OR retrieval_embedding_sources.byte_offset IS NOT NULL \
                OR retrieval_embedding_sources.block_ord IS NOT NULL \
                OR retrieval_embedding_sources.turn_id IS DISTINCT FROM EXCLUDED.turn_id \
                OR retrieval_embedding_sources.operation_ord IS DISTINCT FROM EXCLUDED.operation_ord \
                OR retrieval_embedding_sources.content_hash IS DISTINCT FROM EXCLUDED.content_hash \
                OR retrieval_embedding_sources.index_status = 'deleted' \
                OR retrieval_embedding_sources.deleted_at IS NOT NULL \
             RETURNING source_key \
         ) \
         DELETE FROM retrieval_embeddings re \
          USING changed_source changed \
          WHERE re.source_key = changed.source_key",
    )
    .bind(session_uuid)
    .bind(column(operations, |op| op.turn_id))
    .bind(column(operations, |op| op.operation_ord))
    .execute(&mut **tx).await.context("refresh operation retrieval sources")?;
    Ok(())
}

/// After a rebuild, operation sources whose operation did not come back.
async fn reconcile_operation_sources(
    tx: &mut Transaction<'_, Postgres>,
    session_uuid: Uuid,
) -> anyhow::Result<()> {
    sqlx::query(
        "WITH stale AS ( \
             SELECT source_key FROM retrieval_embedding_sources s \
              WHERE s.session_uuid = $1 \
                AND s.source_family IN ('operation_call', 'operation_result') \
                AND s.deleted_at IS NULL \
                AND NOT EXISTS (SELECT 1 FROM timeline_operations o \
                                 WHERE o.session_uuid = s.session_uuid AND o.turn_id = s.turn_id \
                                   AND o.operation_ord = s.operation_ord) \
         ), removed_embeddings AS ( \
             DELETE FROM retrieval_embeddings re USING stale \
              WHERE re.source_key = stale.source_key RETURNING re.source_key \
         ) \
         UPDATE retrieval_embedding_sources s \
            SET index_status = 'deleted', deleted_at = NOW(), updated_at = NOW() \
           FROM stale WHERE s.source_key = stale.source_key",
    )
    .bind(session_uuid)
    .execute(&mut **tx)
    .await
    .context("reconcile operation retrieval sources")?;
    Ok(())
}
