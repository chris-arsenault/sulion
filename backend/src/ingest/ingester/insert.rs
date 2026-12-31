//! Ordered transcript batches shared by file ingestion and archive replay.

use chrono::{DateTime, Utc};
use ring::digest;
use serde_json::Value;
use std::collections::HashSet;
use std::path::Path;
use uuid::Uuid;

use crate::db::Pool;
use crate::ingest::activity_projection::project_latest;
use crate::ingest::canonical::{parse_transcript_json, Block, BlockKind, CanonicalEvent, Speaker};
use crate::ingest::column;

use super::canonical_backfill::{detect_compaction_parent, set_parent_session};
use super::codex_lineage::{
    detect_codex_parent_session, enrich_codex_lineage, update_codex_context, CodexSessionContext,
};
use super::TranscriptSource;

struct Event {
    offset: i64,
    timestamp: DateTime<Utc>,
    kind: String,
    value: Value,
    parsed: CanonicalEvent,
}

pub(super) struct Batch {
    session: Uuid,
    source: TranscriptSource,
    events: Vec<Event>,
    lines: usize,
    bytes: usize,
    pub parse_errors: u64,
}

impl Batch {
    pub fn new(session: Uuid, source: TranscriptSource) -> Self {
        Self {
            session,
            source,
            events: Vec::new(),
            lines: 0,
            bytes: 0,
            parse_errors: 0,
        }
    }

    pub fn full(&self) -> bool {
        self.lines >= 200 || self.bytes >= 1024 * 1024
    }

    pub fn push(
        &mut self,
        byte_offset: i64,
        line: &[u8],
        codex_ctx: Option<&mut CodexSessionContext>,
        subagent_tool_use_id: Option<&str>,
        fallback_timestamp: Option<DateTime<Utc>>,
    ) {
        self.lines += 1;
        self.bytes += line.len();
        let session_uuid = self.session;
        let source = self.source;
        if line.iter().all(|b| b.is_ascii_whitespace()) {
            return;
        }

        let value = match parse_transcript_json(line) {
            Ok(v) => v,
            Err(err) => {
                tracing::warn!(
                    %err,
                    session = %session_uuid,
                    byte_offset,
                    "malformed JSONL line, skipping",
                );
                self.parse_errors += 1;
                return;
            }
        };

        // Later Codex records in this batch depend on the preceding context.
        let mut parsed = parse_canonical_event(
            source.agent_id(),
            &value,
            session_uuid,
            byte_offset,
            codex_ctx.as_deref(),
        );
        // Subagent transcripts link every unclaimed record back to the
        // parent's spawning tool pair so the timeline's lineage walk finds
        // the whole sidechain.
        if let Some(tool_use_id) = subagent_tool_use_id {
            if parsed.related_tool_use_id.is_none() {
                parsed.related_tool_use_id = Some(tool_use_id.to_string());
            }
        }
        let kind = stored_event_kind(source, &value);
        let timestamp = parse_event_timestamp(&value)
            .or(fallback_timestamp)
            .unwrap_or_else(Utc::now);

        if kind == "unknown" {
            tracing::debug!(
                session = %session_uuid,
                byte_offset,
                agent = source.agent_id(),
                "event without explicit type — stored as 'unknown'",
            );
        }

        if let Some(ctx) = codex_ctx {
            update_codex_context(ctx, &value, session_uuid);
        }
        self.events.push(Event {
            offset: byte_offset,
            timestamp,
            kind,
            parsed,
            value,
        });
    }

    pub async fn commit(
        mut self,
        pool: &Pool,
        checkpoint: Option<(&Path, i64)>,
    ) -> sqlx::Result<u64> {
        let session = self.session;
        let source = self.source;
        let parent = self.events.iter().find_map(|e| match source {
            TranscriptSource::ClaudeCode => detect_compaction_parent(&e.value, session),
            TranscriptSource::Codex => detect_codex_parent_session(&e.value, session),
            TranscriptSource::Antigravity => crate::ingest::canonical::antigravity_parent(&e.value),
        });
        let mut tx = pool.begin().await?;
        let mut inserted = insert_events(&mut tx, session, &self.events).await?;
        // RETURNING has no order guarantee. Keep transcript order, consuming each key once.
        self.events.retain(|e| inserted.remove(&e.offset));
        let count = self.events.len() as u64;
        let first = self.events.first().map(|e| e.offset);
        self.events
            .retain(|e| e.parsed.subtype.as_deref() != Some("inherited_history"));
        let blocks: Vec<_> = self
            .events
            .iter()
            .flat_map(|e| {
                e.parsed
                    .blocks
                    .iter()
                    .map(move |b| (e.offset, e.parsed.speaker, b))
            })
            .collect();
        write_blocks(&mut tx, session, &blocks, false).await?;
        crate::ingest::usage::upsert_batch(
            &mut tx,
            session,
            source,
            self.events
                .iter()
                .map(|e| (e.offset, e.timestamp, &e.value)),
        )
        .await?;
        if let Some((path, offset)) = checkpoint {
            super::set_offset(&mut *tx, session, path, offset, first).await?;
        }
        tx.commit().await?;
        self.project(pool).await;
        if let Some(parent) = parent {
            if let Err(err) = set_parent_session(pool, session, parent).await {
                tracing::warn!(%err, %session, %parent, "set_parent_session failed");
            }
        }
        Ok(count)
    }

    async fn project(&self, pool: &Pool) {
        let session = self.session;
        let agent = self.source.agent_id();
        if let Err(err) = crate::ingest::metadata::upsert_batch(
            pool,
            session,
            agent,
            self.events.iter().map(|e| &e.value),
        )
        .await
        {
            tracing::warn!(%err, %session, "agent session metadata upsert failed");
        }
        // Preserve the first offset of every actual change, including A -> B -> A.
        let mut previous = None;
        for event in &self.events {
            let Some(obs) = crate::model_switches::observation_from_event(agent, &event.value)
            else {
                continue;
            };
            let key = (obs.model, obs.effort);
            if previous.as_ref() == Some(&key) {
                continue;
            }
            if let Err(err) = crate::model_switches::observe_event(
                pool,
                session,
                agent,
                &event.value,
                event.offset,
                event.timestamp,
            )
            .await
            {
                tracing::warn!(%err, %session, "model switch observation failed");
            } else {
                previous = Some(key);
            }
        }
        project_latest(
            pool,
            session,
            self.source,
            self.events.iter().rev().map(|e| &e.value),
        )
        .await;
    }
}

async fn insert_events(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    session: Uuid,
    events: &[Event],
) -> sqlx::Result<HashSet<i64>> {
    if events.is_empty() {
        return Ok(HashSet::new());
    }
    let offsets = sqlx::query_scalar::<_, i64>(
        "INSERT INTO events
            (session_uuid, byte_offset, timestamp, kind, payload, agent, speaker, content_kind,
             event_uuid, parent_event_uuid, related_tool_use_id, is_sidechain, is_meta, subtype, search_text)
         SELECT $1, batch.* FROM UNNEST(
            $2::bigint[], $3::timestamptz[], $4::text[], $5::jsonb[], $6::text[], $7::text[],
            $8::text[], $9::text[], $10::text[], $11::text[], $12::boolean[], $13::boolean[],
            $14::text[], $15::text[]) AS batch
         ON CONFLICT (session_uuid, byte_offset) DO NOTHING RETURNING byte_offset",
    )
    .bind(session)
    .bind(column(events, |e| e.offset))
    .bind(column(events, |e| e.timestamp))
    .bind(column(events, |e| e.kind.as_str()))
    .bind(column(events, |e| &e.value))
    .bind(column(events, |e| e.parsed.agent))
    .bind(column(events, |e| e.parsed.speaker.as_str()))
    .bind(column(events, |e| e.parsed.content_kind.as_str()))
    .bind(column(events, |e| e.parsed.event_uuid.as_deref()))
    .bind(column(events, |e| e.parsed.parent_event_uuid.as_deref()))
    .bind(column(events, |e| e.parsed.related_tool_use_id.as_deref()))
    .bind(column(events, |e| e.parsed.is_sidechain))
    .bind(column(events, |e| e.parsed.is_meta))
    .bind(column(events, |e| e.parsed.subtype.as_deref()))
    .bind(column(events, |e| e.parsed.search_text()))
    .fetch_all(&mut **tx)
    .await?;
    Ok(offsets.into_iter().collect())
}

pub(super) fn parse_canonical_event(
    agent: &str,
    value: &Value,
    session_uuid: Uuid,
    byte_offset: i64,
    codex_ctx: Option<&CodexSessionContext>,
) -> CanonicalEvent {
    use crate::ingest::canonical::EventParser;
    let mut parsed = match agent {
        "codex" => crate::ingest::canonical::CodexParser.parse(value),
        "antigravity" => crate::ingest::canonical::AntigravityParser.parse(value),
        _ => crate::ingest::canonical::ClaudeParser.parse(value),
    };
    if agent == "codex" {
        enrich_codex_lineage(&mut parsed, value, session_uuid, byte_offset, codex_ctx);
    }
    parsed
}

fn stored_event_kind(source: TranscriptSource, value: &Value) -> String {
    match source {
        TranscriptSource::ClaudeCode | TranscriptSource::Antigravity => value
            .get("type")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown")
            .to_string(),
        TranscriptSource::Codex => {
            let outer = crate::ingest::canonical::codex_record_kind(value).unwrap_or("");
            let subtype = value
                .pointer("/payload/type")
                .and_then(Value::as_str)
                .filter(|kind| !kind.is_empty())
                .unwrap_or("unknown");
            match outer {
                "response_item" | "event_msg" => subtype.to_string(),
                "" => subtype.to_string(),
                _ => outer.to_string(),
            }
        }
    }
}

fn parse_event_timestamp(value: &Value) -> Option<DateTime<Utc>> {
    value
        .get("timestamp")
        .or_else(|| value.get("ts"))
        .or_else(|| value.get("created_at"))
        .and_then(|v| v.as_str())
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.with_timezone(&Utc))
}

pub(super) async fn insert_blocks(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    session_uuid: Uuid,
    byte_offset: i64,
    speaker: Speaker,
    blocks: &[Block],
) -> sqlx::Result<()> {
    let rows: Vec<_> = blocks.iter().map(|b| (byte_offset, speaker, b)).collect();
    write_blocks(tx, session_uuid, &rows, true).await
}

async fn write_blocks(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    session_uuid: Uuid,
    blocks: &[(i64, Speaker, &Block)],
    rewrite: bool,
) -> sqlx::Result<()> {
    if blocks.is_empty() {
        return Ok(());
    }
    sqlx::query(
        "INSERT INTO event_blocks \
                 (session_uuid, byte_offset, ord, kind, text, \
                  tool_id, tool_name, tool_name_canonical, tool_input, tool_output, is_error, raw) \
             SELECT $1, batch.* FROM UNNEST(
                $2::bigint[], $3::int[], $4::text[], $5::text[], $6::text[], $7::text[],
                $8::text[], $9::jsonb[], $10::jsonb[], $11::boolean[], $12::jsonb[]) AS batch \
             ON CONFLICT (session_uuid, byte_offset, ord) DO UPDATE SET \
                 kind = EXCLUDED.kind, \
                 text = EXCLUDED.text, \
                 tool_id = EXCLUDED.tool_id, \
                 tool_name = EXCLUDED.tool_name, \
                 tool_name_canonical = EXCLUDED.tool_name_canonical, \
                 tool_input = EXCLUDED.tool_input, \
                 tool_output = EXCLUDED.tool_output, \
                 is_error = EXCLUDED.is_error, \
                 raw = EXCLUDED.raw",
    )
    .bind(session_uuid)
    .bind(column(blocks, |r| r.0))
    .bind(column(blocks, |(_, _, b)| b.ord))
    .bind(column(blocks, |(_, _, b)| b.kind.as_str()))
    .bind(column(blocks, |(_, _, b)| b.text.as_deref()))
    .bind(column(blocks, |(_, _, b)| b.tool_id.as_deref()))
    .bind(column(blocks, |(_, _, b)| b.tool_name.as_deref()))
    .bind(column(blocks, |(_, _, b)| b.tool_name_canonical.as_deref()))
    .bind(column(blocks, |(_, _, b)| b.tool_input.as_ref()))
    .bind(column(blocks, |(_, _, b)| b.tool_output.as_ref()))
    .bind(column(blocks, |(_, _, b)| b.is_error))
    .bind(column(blocks, |(_, _, b)| b.raw.as_ref()))
    .execute(&mut **tx)
    .await?;
    let mut sources = Vec::new();
    for &(offset, speaker, block) in blocks {
        let source = event_embedding_source(speaker, block)
            .map(|(kind, text)| (kind, text.trim()))
            .filter(|(_, text)| !text.is_empty());
        if source.is_none() && !rewrite {
            continue;
        }
        let key = format!("event:{session_uuid}:{offset}:{}", block.ord);
        if let Some((kind, text)) = source {
            sources.push((kind, key, offset, block.ord, hash_text(text)));
        } else {
            mark_embedding_source_deleted(tx, &key).await?;
        }
    }
    if sources.is_empty() {
        return Ok(());
    }
    sqlx::query(
        "INSERT INTO retrieval_embedding_sources \
            (source_family, source_kind, source_key, session_uuid, byte_offset, block_ord, \
             content_hash, index_status, index_error, last_seen_at, dirty_at, deleted_at, updated_at) \
         SELECT 'event_block', kind, key, $1, off, ord, hash, 'pending', NULL, NOW(), NOW(), NULL, NOW()
         FROM UNNEST($2::text[], $3::text[], $4::bigint[], $5::int[], $6::text[]) AS s(kind,key,off,ord,hash) \
         ON CONFLICT (source_key) DO UPDATE SET \
             source_family = 'event_block', \
             source_kind = EXCLUDED.source_kind, \
             session_uuid = EXCLUDED.session_uuid, \
             byte_offset = EXCLUDED.byte_offset, \
             block_ord = EXCLUDED.block_ord, \
             turn_id = NULL, \
             operation_ord = NULL, \
             content_hash = EXCLUDED.content_hash, \
             index_status = 'pending', \
             index_error = NULL, \
             dirty_at = NOW(), \
             deleted_at = NULL, \
             updated_at = NOW()",
    )
    .bind(session_uuid)
    .bind(column(&sources, |s| s.0))
    .bind(column(&sources, |s| &s.1))
    .bind(column(&sources, |s| s.2))
    .bind(column(&sources, |s| s.3))
    .bind(column(&sources, |s| &s.4))
    .execute(&mut **tx)
    .await?;
    Ok(())
}

fn event_embedding_source(speaker: Speaker, block: &Block) -> Option<(&'static str, &str)> {
    match (speaker, block.kind) {
        (Speaker::Assistant, BlockKind::Text) => Some(("assistant_text", block.text.as_deref()?)),
        (Speaker::User, BlockKind::Text) => Some(("user_prompt", block.text.as_deref()?)),
        (Speaker::Summary, BlockKind::Text) => Some(("summary", block.text.as_deref()?)),
        (_, BlockKind::ToolResult) if block.is_error.unwrap_or(false) => {
            Some(("tool_error", block.text.as_deref()?))
        }
        _ => None,
    }
}

async fn mark_embedding_source_deleted(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    source_key: &str,
) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM retrieval_embeddings WHERE source_key = $1")
        .bind(source_key)
        .execute(&mut **tx)
        .await?;
    sqlx::query(
        "UPDATE retrieval_embedding_sources \
            SET index_status = 'deleted', deleted_at = NOW(), updated_at = NOW() \
          WHERE source_key = $1",
    )
    .bind(source_key)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

fn hash_text(text: &str) -> String {
    let hash = digest::digest(&digest::SHA256, text.as_bytes());
    hash.as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
