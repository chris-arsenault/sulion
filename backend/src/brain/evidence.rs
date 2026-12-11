use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use super::{Error, Tx};

#[derive(Debug, Clone, Copy, Deserialize, Serialize, sqlx::Type, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub enum EvidenceRole {
    Support,
    Contradiction,
    Correction,
    Verification,
    Motivation,
    Derivation,
}

#[derive(Debug, Deserialize)]
pub struct EvidenceInput {
    pub(super) role: EvidenceRole,
    pub(super) source: EvidenceSource,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum EvidenceSource {
    Turn {
        session_uuid: Uuid,
        turn_id: i64,
    },
    Block {
        session_uuid: Uuid,
        byte_offset: i64,
        block_ordinal: i32,
    },
    PlanEvent {
        plan_id: Uuid,
        event_id: i64,
    },
    Unavailable {
        reason: String,
    },
}

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct Evidence {
    pub role: EvidenceRole,
    pub source_kind: String,
    pub source_id: Option<Uuid>,
    pub source_position: Option<i64>,
    pub block_ordinal: Option<i32>,
    pub agent: Option<String>,
    pub availability: String,
    pub unavailable_reason: Option<String>,
    pub content: Option<Value>,
}

pub(super) async fn write(
    tx: &mut Tx<'_>,
    id: Uuid,
    revision: i64,
    evidence: Option<Vec<EvidenceInput>>,
) -> Result<(), Error> {
    let Some(evidence) = evidence else {
        sqlx::query(
            "INSERT INTO brain_evidence
             SELECT memory_id, $2, ordinal, role, source_kind, source_id, source_position,
                    block_ordinal, source_fingerprint, unavailable_reason
             FROM brain_evidence WHERE memory_id = $1 AND revision = $2 - 1",
        )
        .bind(id)
        .bind(revision)
        .execute(&mut **tx)
        .await?;
        return Ok(());
    };

    for (ordinal, input) in evidence.into_iter().enumerate() {
        let (kind, source_id, position, block, reason) = match input.source {
            EvidenceSource::Turn {
                session_uuid,
                turn_id,
            } => ("turn", Some(session_uuid), Some(turn_id), None, None),
            EvidenceSource::Block {
                session_uuid,
                byte_offset,
                block_ordinal,
            } => (
                "block",
                Some(session_uuid),
                Some(byte_offset),
                Some(block_ordinal),
                None,
            ),
            EvidenceSource::PlanEvent { plan_id, event_id } => {
                ("plan_event", Some(plan_id), Some(event_id), None, None)
            }
            EvidenceSource::Unavailable { reason } => {
                ("unavailable", None, None, None, Some(reason))
            }
        };
        let inserted = sqlx::query(
            "WITH previous AS (
                SELECT source_fingerprint FROM brain_evidence
                WHERE memory_id = $1 AND revision = $2 - 1 AND source_kind = $5
                  AND source_id = $6 AND source_position = $7 AND block_ordinal IS NOT DISTINCT FROM $8
                LIMIT 1
             ), block AS (
                SELECT fingerprint FROM brain_canonical_blocks
                WHERE $5 = 'block' AND (session_uuid, byte_offset, ord) = ($6, $7, $8)
             )
             INSERT INTO brain_evidence (memory_id, revision, ordinal, role, source_kind,
                source_id, source_position, block_ordinal, source_fingerprint, unavailable_reason)
             SELECT $1, $2, $3, $4, $5, $6, $7, $8,
                    COALESCE((SELECT source_fingerprint FROM previous), (SELECT fingerprint FROM block)), $9
             WHERE EXISTS (SELECT 1 FROM previous) OR EXISTS (SELECT 1 FROM block)
                OR ($5 = 'turn' AND EXISTS (
                    SELECT 1 FROM timeline_turns WHERE (session_uuid, turn_id) = ($6, $7)))
                OR ($5 = 'plan_event' AND EXISTS (
                    SELECT 1 FROM plan_events WHERE (plan_id, id) = ($6, $7)))
                OR ($5 = 'unavailable' AND length(btrim($9)) > 0)",
        )
        .bind(id)
        .bind(revision)
        .bind(i32::try_from(ordinal).map_err(|_| Error::Invalid("too many sources"))?)
        .bind(input.role)
        .bind(kind)
        .bind(source_id)
        .bind(position)
        .bind(block)
        .bind(reason)
        .execute(&mut **tx)
        .await?;
        if inserted.rows_affected() == 0 {
            return Err(Error::Invalid(
                "evidence source is missing or has no explanation",
            ));
        }
    }
    Ok(())
}

pub(super) async fn load(
    tx: &mut Tx<'_>,
    id: Uuid,
    revision: i64,
) -> Result<Vec<Evidence>, sqlx::Error> {
    sqlx::query_as::<_, Evidence>(
        "SELECT x.role, x.source_kind, x.source_id, x.source_position, x.block_ordinal,
                s.agent, x.unavailable_reason,
                CASE
                  WHEN t.turn_id IS NOT NULL OR p.id IS NOT NULL THEN 'available'
                  WHEN b.fingerprint = x.source_fingerprint THEN 'available'
                  WHEN b.fingerprint IS NOT NULL THEN 'changed'
                  WHEN x.source_kind = 'unavailable' THEN 'unavailable'
                  WHEN s.purged_at IS NOT NULL AND s.archive_key IS NOT NULL THEN 'archived'
                  ELSE 'missing'
                END AS availability,
                CASE
                  WHEN x.source_kind = 'turn' AND t.turn_id IS NOT NULL
                    THEN jsonb_build_object('preview', t.preview, 'start_timestamp', t.start_timestamp)
                  WHEN x.source_kind = 'plan_event' AND p.id IS NOT NULL THEN to_jsonb(p)
                  WHEN b.fingerprint = x.source_fingerprint THEN b.content
                END AS content
         FROM brain_evidence x
         LEFT JOIN claude_sessions s ON x.source_kind IN ('turn', 'block') AND s.session_uuid = x.source_id
         LEFT JOIN timeline_turns t ON x.source_kind = 'turn'
           AND (t.session_uuid, t.turn_id) = (x.source_id, x.source_position)
         LEFT JOIN brain_canonical_blocks b ON x.source_kind = 'block'
           AND (b.session_uuid, b.byte_offset, b.ord) = (x.source_id, x.source_position, x.block_ordinal)
         LEFT JOIN plan_events p ON x.source_kind = 'plan_event'
           AND (p.plan_id, p.id) = (x.source_id, x.source_position)
         WHERE (x.memory_id, x.revision) = ($1, $2) ORDER BY x.ordinal",
    )
    .bind(id)
    .bind(revision)
    .fetch_all(&mut **tx)
    .await
}
