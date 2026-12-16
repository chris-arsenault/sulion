//! Phase 8 — Learning effectiveness and recall-delivery evaluation.
//!
//! Tracks explicit operator/agent verdicts on recalled memories and combines
//! `brain_recall_events` with subsequent session turn signals. Reports measured
//! evidence and sample sizes honestly without asserting unsupported causality.

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::db::Pool;

use super::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RecallVerdict {
    Helpful,
    Exception,
    Misapplied,
    Ignored,
    RetrievalMiss,
}

impl RecallVerdict {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Helpful => "helpful",
            Self::Exception => "exception",
            Self::Misapplied => "misapplied",
            Self::Ignored => "ignored",
            Self::RetrievalMiss => "retrieval_miss",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, JsonSchema)]
pub struct RecordFeedbackInput {
    pub recall_event_id: Option<Uuid>,
    pub memory_id: Uuid,
    pub revision: Option<i64>,
    pub verdict: RecallVerdict,
    #[serde(default)]
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct RecallFeedbackView {
    pub id: Uuid,
    pub recall_event_id: Option<Uuid>,
    pub memory_id: Uuid,
    pub revision: i64,
    pub verdict: String,
    pub note: String,
    pub recorded_by: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct MemoryEffectivenessRow {
    pub memory_id: Uuid,
    pub title: String,
    pub repository: Option<String>,
    pub authority: String,
    pub mandatory: bool,
    pub recalls_30d: i64,
    pub mandatory_recalls_30d: i64,
    pub helpful_count: i64,
    pub exception_count: i64,
    pub misapplied_count: i64,
    pub ignored_count: i64,
    pub retrieval_miss_count: i64,
    pub sessions_with_followup_errors: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EffectivenessSummary {
    pub window_days: i64,
    pub total_recall_events_30d: i64,
    pub unique_sessions_recalled_30d: i64,
    pub total_revisions_delivered_30d: i64,
    pub helpful_verdicts: i64,
    pub exception_verdicts: i64,
    pub misapplied_verdicts: i64,
    pub ignored_verdicts: i64,
    pub retrieval_miss_verdicts: i64,
    pub top_memories: Vec<MemoryEffectivenessRow>,
    pub recent_feedback: Vec<RecallFeedbackView>,
}

pub async fn record_feedback(
    pool: &Pool,
    input: RecordFeedbackInput,
    actor: &str,
) -> Result<RecallFeedbackView, Error> {
    let revision: i64 = sqlx::query_scalar(
        "SELECT COALESCE($2,head_revision) FROM visible_memories($3) WHERE id=$1",
    )
    .bind(input.memory_id)
    .bind(input.revision)
    .bind(crate::tenant::current())
    .fetch_optional(pool)
    .await?
    .ok_or(Error::NotFound)?;
    if let Some(event) = input.recall_event_id {
        if !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM visible_recalls($1) WHERE id=$2)",
        )
        .bind(crate::tenant::current())
        .bind(event)
        .fetch_one(pool)
        .await?
        {
            return Err(Error::NotFound);
        }
    }
    let id = Uuid::new_v4();
    let row: RecallFeedbackView = sqlx::query_as(
        "INSERT INTO brain_recall_feedback (
             id, recall_event_id, memory_id, revision, verdict, note, recorded_by
         )
         VALUES ($1, $2, $3, $4, $5, $6, $7)
         RETURNING id, recall_event_id, memory_id, revision, verdict, note, recorded_by, created_at",
    )
    .bind(id)
    .bind(input.recall_event_id)
    .bind(input.memory_id)
    .bind(revision)
    .bind(input.verdict.as_str())
    .bind(input.note.trim())
    .bind(actor)
    .fetch_one(pool)
    .await?;
    Ok(row)
}

pub async fn summarize(pool: &Pool) -> Result<EffectivenessSummary, Error> {
    let (total_recall_events_30d, unique_sessions_recalled_30d, total_revisions_delivered_30d): (
        i64,
        i64,
        i64,
    ) = sqlx::query_as(
        "SELECT
             (SELECT COUNT(*) FROM visible_recalls($1) WHERE recalled_at >= NOW() - INTERVAL '30 days'),
             (SELECT COUNT(DISTINCT agent_session_uuid) FROM visible_recalls($1)
               WHERE agent_session_uuid IS NOT NULL AND recalled_at >= NOW() - INTERVAL '30 days'),
             (SELECT COUNT(*) FROM brain_recall_event_revisions rr
                JOIN visible_recalls($1) e ON e.id = rr.recall_event_id
               WHERE e.recalled_at >= NOW() - INTERVAL '30 days')",
    )
    .bind(crate::tenant::current()).fetch_one(pool)
    .await?;

    let (helpful, exception, misapplied, ignored, retrieval_miss): (i64, i64, i64, i64, i64) =
        sqlx::query_as(
            "SELECT
                 COUNT(*) FILTER (WHERE verdict = 'helpful'),
                 COUNT(*) FILTER (WHERE verdict = 'exception'),
                 COUNT(*) FILTER (WHERE verdict = 'misapplied'),
                 COUNT(*) FILTER (WHERE verdict = 'ignored'),
                 COUNT(*) FILTER (WHERE verdict = 'retrieval_miss')
               FROM brain_recall_feedback WHERE memory_id IN (SELECT id FROM visible_memories($1))",
        )
        .bind(crate::tenant::current())
        .fetch_one(pool)
        .await?;

    let top_memories: Vec<MemoryEffectivenessRow> = sqlx::query_as(
        "SELECT m.id AS memory_id,
                r.title,
                rep.repo_name AS repository,
                r.authority,
                r.mandatory,
                COUNT(DISTINCT rr.recall_event_id)
                    FILTER (WHERE e.recalled_at >= NOW() - INTERVAL '30 days') AS recalls_30d,
                COUNT(DISTINCT rr.recall_event_id)
                    FILTER (WHERE e.recalled_at >= NOW() - INTERVAL '30 days' AND rr.channel = 'mandatory') AS mandatory_recalls_30d,
                COUNT(DISTINCT f.id) FILTER (WHERE f.verdict = 'helpful') AS helpful_count,
                COUNT(DISTINCT f.id) FILTER (WHERE f.verdict = 'exception') AS exception_count,
                COUNT(DISTINCT f.id) FILTER (WHERE f.verdict = 'misapplied') AS misapplied_count,
                COUNT(DISTINCT f.id) FILTER (WHERE f.verdict = 'ignored') AS ignored_count,
                COUNT(DISTINCT f.id) FILTER (WHERE f.verdict = 'retrieval_miss') AS retrieval_miss_count,
                COUNT(DISTINCT e.agent_session_uuid) FILTER (
                    WHERE e.agent_session_uuid IS NOT NULL
                      AND EXISTS (
                          SELECT 1 FROM timeline_turns t
                           WHERE t.session_uuid = e.agent_session_uuid
                             AND t.start_timestamp > e.recalled_at
                             AND t.has_errors = TRUE
                      )
                ) AS sessions_with_followup_errors
           FROM visible_memories($1) m
           JOIN brain_revisions r ON r.memory_id = m.id AND r.revision = m.head_revision
           LEFT JOIN repo_runtime_state rep ON rep.repo_id = r.repository_id
           LEFT JOIN brain_recall_event_revisions rr ON rr.memory_id = m.id
           LEFT JOIN visible_recalls($1) e ON e.id = rr.recall_event_id
           LEFT JOIN brain_recall_feedback f ON f.memory_id = m.id
          WHERE r.state = 'active'
          GROUP BY m.id, r.title, rep.repo_name, r.authority, r.mandatory
         HAVING COUNT(DISTINCT e.id) > 0 OR COUNT(DISTINCT f.id) > 0
          ORDER BY recalls_30d DESC, helpful_count DESC, m.id
          LIMIT 25",
    )
    .bind(crate::tenant::current()).fetch_all(pool)
    .await?;

    let recent_feedback: Vec<RecallFeedbackView> = sqlx::query_as(
        "SELECT id, recall_event_id, memory_id, revision, verdict, note, recorded_by, created_at
           FROM brain_recall_feedback WHERE memory_id IN (SELECT id FROM visible_memories($1))
          ORDER BY created_at DESC
          LIMIT 20",
    )
    .bind(crate::tenant::current())
    .fetch_all(pool)
    .await?;

    Ok(EffectivenessSummary {
        window_days: 30,
        total_recall_events_30d,
        unique_sessions_recalled_30d,
        total_revisions_delivered_30d,
        helpful_verdicts: helpful,
        exception_verdicts: exception,
        misapplied_verdicts: misapplied,
        ignored_verdicts: ignored,
        retrieval_miss_verdicts: retrieval_miss,
        top_memories,
        recent_feedback,
    })
}
