//! Durable Brain cognition schedules, job history, and portfolio overview.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::db::Pool;

use super::activity::{self, BackfillStatus};
use super::effectiveness::{self, EffectivenessSummary};
use super::Error;

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct JobScheduleView {
    pub job_kind: String,
    pub paused: bool,
    pub cadence_hours: i32,
    pub trigger_requested_at: Option<DateTime<Utc>>,
    pub updated_at: DateTime<Utc>,
    pub last_completed_at: Option<DateTime<Utc>>,
    pub last_status: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct CognitionJobView {
    pub id: i64,
    pub name: String,
    pub title: String,
    pub status: String,
    pub processed: i64,
    pub total: Option<i64>,
    pub error: Option<String>,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub cognition_session_uuid: Option<Uuid>,
    pub cognition_kind: Option<String>,
    pub memories_written: i64,
    pub episodes_written: i64,
    pub inquiries_opened: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrainOverviewCounts {
    pub active_memories: i64,
    pub archived_memories: i64,
    pub invalidated_memories: i64,
    pub mandatory_memories: i64,
    pub open_episodes: i64,
    pub total_episodes: i64,
    pub open_inquiries: i64,
    pub investigating_inquiries: i64,
    pub unresolved_conflicts: i64,
    pub reconciliation_candidates: i64,
    pub observations_count: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct KindBucket {
    pub label: String,
    pub count: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct BrainOverview {
    pub counts: BrainOverviewCounts,
    pub by_kind: Vec<KindBucket>,
    pub by_authority: Vec<KindBucket>,
    pub by_repository: Vec<KindBucket>,
    pub backfill: BackfillStatus,
    pub schedules: Vec<JobScheduleView>,
    pub recent_jobs: Vec<CognitionJobView>,
    pub effectiveness: EffectivenessSummary,
}

pub fn job_name_for_kind(kind: &str) -> Option<&'static str> {
    match kind {
        "reflection" => Some("brain-reflection"),
        "reconciliation" => Some("brain-reconciliation"),
        "investigation" => Some("brain-investigation"),
        "synthesis" => Some("brain-synthesis"),
        _ => None,
    }
}

pub async fn list_schedules(pool: &Pool) -> Result<Vec<JobScheduleView>, Error> {
    let rows: Vec<JobScheduleView> = sqlx::query_as(
        "SELECT s.job_kind,
                s.paused,
                s.cadence_hours,
                s.trigger_requested_at,
                s.updated_at,
                (SELECT MAX(j.finished_at) FROM ingest_jobs j
                  WHERE j.name = 'brain-' || s.job_kind AND j.status = 'completed') AS last_completed_at,
                (SELECT j.status FROM ingest_jobs j
                  WHERE j.name = 'brain-' || s.job_kind
                  ORDER BY j.started_at DESC LIMIT 1) AS last_status
           FROM brain_job_schedules s
          ORDER BY CASE s.job_kind
                       WHEN 'reflection' THEN 0
                       WHEN 'reconciliation' THEN 1
                       WHEN 'investigation' THEN 2
                       ELSE 3
                   END",
    )
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

#[derive(Debug, Clone, Deserialize)]
pub struct UpdateScheduleInput {
    pub paused: Option<bool>,
    pub cadence_hours: Option<i32>,
}

pub async fn update_schedule(
    pool: &Pool,
    job_kind: &str,
    input: UpdateScheduleInput,
) -> Result<JobScheduleView, Error> {
    if job_name_for_kind(job_kind).is_none() {
        return Err(Error::Invalid("unknown Brain schedule kind"));
    }
    if let Some(hours) = input.cadence_hours {
        if !(1..=720).contains(&hours) {
            return Err(Error::Invalid("cadence_hours must be between 1 and 720"));
        }
    }
    let updated = sqlx::query(
        "UPDATE brain_job_schedules
            SET paused = COALESCE($2, paused),
                cadence_hours = COALESCE($3, cadence_hours),
                updated_at = NOW()
          WHERE job_kind = $1",
    )
    .bind(job_kind)
    .bind(input.paused)
    .bind(input.cadence_hours)
    .execute(pool)
    .await?;
    if updated.rows_affected() == 0 {
        return Err(Error::NotFound);
    }
    let all = list_schedules(pool).await?;
    all.into_iter()
        .find(|s| s.job_kind == job_kind)
        .ok_or(Error::NotFound)
}

pub async fn request_manual_run(pool: &Pool, job_kind: &str) -> Result<JobScheduleView, Error> {
    if job_name_for_kind(job_kind).is_none() {
        return Err(Error::Invalid("unknown Brain job kind"));
    }
    let updated = sqlx::query(
        "UPDATE brain_job_schedules
            SET trigger_requested_at = NOW(),
                updated_at = NOW()
          WHERE job_kind = $1",
    )
    .bind(job_kind)
    .execute(pool)
    .await?;
    if updated.rows_affected() == 0 {
        return Err(Error::NotFound);
    }
    let all = list_schedules(pool).await?;
    all.into_iter()
        .find(|s| s.job_kind == job_kind)
        .ok_or(Error::NotFound)
}

pub async fn clear_manual_trigger(pool: &Pool, job_kind: &str) -> Result<(), Error> {
    sqlx::query(
        "UPDATE brain_job_schedules
            SET trigger_requested_at = NULL,
                updated_at = NOW()
          WHERE job_kind = $1",
    )
    .bind(job_kind)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn list_recent_jobs(pool: &Pool, limit: i64) -> Result<Vec<CognitionJobView>, Error> {
    // Only expose the registration for a visible job. Its transcript stays scoped.
    let rows: Vec<CognitionJobView> = sqlx::query_as(
        "SELECT j.id,
                j.name,
                j.label AS title,
                j.status,
                j.progress_current AS processed,
                j.progress_total AS total,
                j.error,
                j.started_at,
                j.finished_at,
                c.session_uuid AS cognition_session_uuid,
                c.kind AS cognition_kind,
                (SELECT COUNT(*) FROM brain_revisions r WHERE r.reflection_job_id = j.id) AS memories_written,
                (SELECT COUNT(*) FROM brain_episodes e WHERE e.reflection_job_id = j.id) AS episodes_written,
                (SELECT COUNT(*) FROM brain_inquiries i WHERE i.reflection_job_id = j.id) AS inquiries_opened
           FROM ingest_jobs j
           LEFT JOIN public.brain_cognition_sessions c ON c.job_id = j.id
          WHERE j.name LIKE 'brain-%'
          ORDER BY j.started_at DESC
          LIMIT $1",
    )
    .bind(limit.clamp(1, 100))
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

pub async fn overview(pool: &Pool) -> Result<BrainOverview, Error> {
    let (
        active_memories,
        archived_memories,
        invalidated_memories,
        mandatory_memories,
        open_episodes,
        total_episodes,
        open_inquiries,
        investigating_inquiries,
        unresolved_conflicts,
        observations_count,
    ): (i64, i64, i64, i64, i64, i64, i64, i64, i64, i64) = sqlx::query_as(
        "SELECT
             (SELECT COUNT(*) FROM brain_memories m JOIN brain_revisions r
                ON r.memory_id = m.id AND r.revision = m.head_revision WHERE r.state = 'active'),
             (SELECT COUNT(*) FROM brain_memories m JOIN brain_revisions r
                ON r.memory_id = m.id AND r.revision = m.head_revision WHERE r.state = 'archived'),
             (SELECT COUNT(*) FROM brain_memories m JOIN brain_revisions r
                ON r.memory_id = m.id AND r.revision = m.head_revision WHERE r.state = 'invalidated'),
             (SELECT COUNT(*) FROM brain_memories m JOIN brain_revisions r
                ON r.memory_id = m.id AND r.revision = m.head_revision
               WHERE r.state = 'active' AND r.mandatory = TRUE),
             (SELECT COUNT(*) FROM brain_episodes WHERE state = 'open'),
             (SELECT COUNT(*) FROM brain_episodes),
             (SELECT COUNT(*) FROM brain_inquiries WHERE status = 'open'),
             (SELECT COUNT(*) FROM brain_inquiries WHERE status = 'investigating'),
             (SELECT COUNT(*) FROM brain_relations rel
                JOIN brain_memories m1 ON m1.id = rel.memory_id AND m1.head_revision = rel.revision
                JOIN brain_revisions r1 ON r1.memory_id = m1.id AND r1.revision = m1.head_revision
                JOIN brain_memories m2 ON m2.id = rel.target_id AND m2.head_revision = rel.target_revision
                JOIN brain_revisions r2 ON r2.memory_id = m2.id AND r2.revision = m2.head_revision
               WHERE rel.kind = 'contradicts' AND r1.state = 'active' AND r2.state = 'active'),
             (SELECT COUNT(*) FROM brain_observations)",
    )
    .fetch_one(pool)
    .await?;

    let candidates = super::reconcile::list_candidates(
        pool,
        &super::reconcile::CandidateQuery {
            limit: Some(50),
            ..Default::default()
        },
    )
    .await
    .unwrap_or_default();

    let by_kind: Vec<KindBucket> = sqlx::query_as(
        "SELECT r.kind AS label, COUNT(*) AS count
           FROM brain_memories m
           JOIN brain_revisions r ON r.memory_id = m.id AND r.revision = m.head_revision
          WHERE r.state = 'active'
          GROUP BY r.kind
          ORDER BY count DESC, label",
    )
    .fetch_all(pool)
    .await?;

    let by_authority: Vec<KindBucket> = sqlx::query_as(
        "SELECT r.authority AS label, COUNT(*) AS count
           FROM brain_memories m
           JOIN brain_revisions r ON r.memory_id = m.id AND r.revision = m.head_revision
          WHERE r.state = 'active'
          GROUP BY r.authority
          ORDER BY count DESC, label",
    )
    .fetch_all(pool)
    .await?;

    let by_repository: Vec<KindBucket> = sqlx::query_as(
        "SELECT COALESCE(rep.repo_name, 'global') AS label, COUNT(*) AS count
           FROM brain_memories m
           JOIN brain_revisions r ON r.memory_id = m.id AND r.revision = m.head_revision
           LEFT JOIN repo_runtime_state rep ON rep.repo_id = r.repository_id
          WHERE r.state = 'active'
          GROUP BY COALESCE(rep.repo_name, 'global')
          ORDER BY count DESC, label
          LIMIT 25",
    )
    .fetch_all(pool)
    .await?;

    let backfill = activity::backfill_status(pool).await?;
    let schedules = list_schedules(pool).await?;
    let recent_jobs = list_recent_jobs(pool, 25).await?;
    let eff = effectiveness::summarize(pool).await?;

    Ok(BrainOverview {
        counts: BrainOverviewCounts {
            active_memories,
            archived_memories,
            invalidated_memories,
            mandatory_memories,
            open_episodes,
            total_episodes,
            open_inquiries,
            investigating_inquiries,
            unresolved_conflicts,
            reconciliation_candidates: candidates.len() as i64,
            observations_count,
        },
        by_kind,
        by_authority,
        by_repository,
        backfill,
        schedules,
        recent_jobs,
        effectiveness: eff,
    })
}
