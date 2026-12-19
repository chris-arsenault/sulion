//! Autonomous maintenance bots: package updates, CI failure healing + stale
//! deployment exercising, and Brain-driven cross-repo ecosystem porting.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::db::Pool;

pub mod ci_heal;
pub mod ecosystem;
pub mod eligibility;
pub mod gate;
pub mod packages;
pub mod report;
pub mod retry;
pub mod runner;
pub mod scheduler;

pub use eligibility::{
    is_breaker_tripped_for, is_repo_busy_with_human, list_repo_eligibility, pushes_last_24h,
    RepoEligibilityView, DAILY_PUSH_CAP,
};
pub use runner::{MaintenanceRunner, RunOutcome, RunSpec};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotKind {
    PackageUpdates,
    CiHeal,
    StaleDeploy,
    EcosystemPort,
}

impl BotKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PackageUpdates => "package_updates",
            Self::CiHeal => "ci_heal",
            Self::StaleDeploy => "stale_deploy",
            Self::EcosystemPort => "ecosystem_port",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "package_updates" => Some(Self::PackageUpdates),
            "ci_heal" => Some(Self::CiHeal),
            "stale_deploy" => Some(Self::StaleDeploy),
            "ecosystem_port" => Some(Self::EcosystemPort),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct MaintenanceRunView {
    pub id: Uuid,
    pub bot_kind: String,
    pub repo_name: String,
    pub trigger_reason: String,
    pub trigger_key: String,
    pub workspace_id: Option<Uuid>,
    pub cognition_session_uuid: Option<Uuid>,
    pub job_id: Option<i64>,
    pub status: String,
    pub base_sha: Option<String>,
    pub head_sha: Option<String>,
    pub pushed_sha: Option<String>,
    pub actions_run_url: Option<String>,
    pub actions_outcome: Option<String>,
    pub blocked_reason: Option<String>,
    pub summary: Option<String>,
    pub details_json: Value,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct RolloutTargetView {
    pub rollout_id: Uuid,
    pub repo_name: String,
    pub status: String,
    pub is_canary: bool,
    pub run_id: Option<Uuid>,
    pub adopted_sha: Option<String>,
    pub note: Option<String>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RolloutView {
    pub id: Uuid,
    pub brain_memory_id: Option<Uuid>,
    pub source_repo: String,
    pub source_commit: Option<String>,
    pub title: String,
    pub summary: String,
    pub instructions: String,
    pub applicability_tags: Vec<String>,
    pub status: String,
    pub canary_repo: Option<String>,
    pub canary_run_id: Option<Uuid>,
    pub canary_verified_at: Option<DateTime<Utc>>,
    pub pause_reason: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub targets: Vec<RolloutTargetView>,
}

#[derive(sqlx::FromRow)]
struct RolloutRow {
    id: Uuid,
    brain_memory_id: Option<Uuid>,
    source_repo: String,
    source_commit: Option<String>,
    title: String,
    summary: String,
    instructions: String,
    applicability_tags: Vec<String>,
    status: String,
    canary_repo: Option<String>,
    canary_run_id: Option<Uuid>,
    canary_verified_at: Option<DateTime<Utc>>,
    pause_reason: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MaintenanceStatusView {
    pub daily_pushes_24h: i64,
    pub daily_push_cap: i64,
    pub repos: Vec<RepoEligibilityView>,
    pub recent_runs: Vec<MaintenanceRunView>,
    pub rollouts: Vec<RolloutView>,
}

pub async fn status(pool: &Pool) -> anyhow::Result<MaintenanceStatusView> {
    let daily_pushes_24h = pushes_last_24h(pool).await?;
    let repos = list_repo_eligibility(pool).await?;
    let recent_runs = list_recent_runs(pool, 40).await?;
    let rollouts = list_rollouts(pool, 25).await?;
    Ok(MaintenanceStatusView {
        daily_pushes_24h,
        daily_push_cap: DAILY_PUSH_CAP,
        repos,
        recent_runs,
        rollouts,
    })
}

pub async fn set_repo_mute(
    pool: &Pool,
    repo_name: &str,
    muted: bool,
    reason: Option<&str>,
) -> anyhow::Result<()> {
    let reason = reason
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned);
    sqlx::query(
        "INSERT INTO maintenance_repo_settings (repo_name, muted, mute_reason, updated_at)
         VALUES ($1, $2, $3, NOW())
         ON CONFLICT (repo_name) DO UPDATE
            SET muted = EXCLUDED.muted,
                mute_reason = EXCLUDED.mute_reason,
                updated_at = NOW()",
    )
    .bind(repo_name)
    .bind(muted)
    .bind(reason)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn list_recent_runs(pool: &Pool, limit: i64) -> anyhow::Result<Vec<MaintenanceRunView>> {
    let rows = sqlx::query_as(
        "SELECT id, bot_kind, repo_name, trigger_reason, trigger_key,
                workspace_id, cognition_session_uuid, job_id, status,
                base_sha, head_sha, pushed_sha, actions_run_url, actions_outcome,
                blocked_reason, summary, details_json, started_at, finished_at
           FROM maintenance_runs
          ORDER BY started_at DESC
          LIMIT $1",
    )
    .bind(limit.clamp(1, 200))
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

pub async fn list_rollouts(pool: &Pool, limit: i64) -> anyhow::Result<Vec<RolloutView>> {
    let rows: Vec<RolloutRow> = sqlx::query_as(
        "SELECT id, brain_memory_id, source_repo, source_commit, title, summary,
                instructions, applicability_tags, status, canary_repo, canary_run_id,
                canary_verified_at, pause_reason, created_at, updated_at
           FROM maintenance_rollouts
          ORDER BY
                CASE status WHEN 'canary' THEN 0 WHEN 'active' THEN 1 WHEN 'paused' THEN 2 ELSE 3 END,
                updated_at DESC
          LIMIT $1",
    )
    .bind(limit.clamp(1, 100))
    .fetch_all(pool)
    .await?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let targets: Vec<RolloutTargetView> = sqlx::query_as(
            "SELECT rollout_id, repo_name, status, is_canary, run_id, adopted_sha, note, updated_at
               FROM maintenance_rollout_targets
              WHERE rollout_id = $1
              ORDER BY is_canary DESC, repo_name",
        )
        .bind(row.id)
        .fetch_all(pool)
        .await?;
        out.push(RolloutView {
            id: row.id,
            brain_memory_id: row.brain_memory_id,
            source_repo: row.source_repo,
            source_commit: row.source_commit,
            title: row.title,
            summary: row.summary,
            instructions: row.instructions,
            applicability_tags: row.applicability_tags,
            status: row.status,
            canary_repo: row.canary_repo,
            canary_run_id: row.canary_run_id,
            canary_verified_at: row.canary_verified_at,
            pause_reason: row.pause_reason,
            created_at: row.created_at,
            updated_at: row.updated_at,
            targets,
        });
    }
    Ok(out)
}

pub async fn update_rollout_status(
    pool: &Pool,
    id: Uuid,
    status: &str,
    reason: Option<&str>,
) -> anyhow::Result<bool> {
    anyhow::ensure!(
        matches!(
            status,
            "canary" | "active" | "paused" | "completed" | "canceled"
        ),
        "invalid rollout status `{status}`"
    );
    let pause_reason = if status == "paused" || status == "canceled" {
        reason.map(str::trim).filter(|s| !s.is_empty())
    } else {
        None
    };
    let result = sqlx::query(
        "UPDATE maintenance_rollouts
            SET status = $2,
                pause_reason = $3,
                updated_at = NOW()
          WHERE id = $1",
    )
    .bind(id)
    .bind(status)
    .bind(pause_reason)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() > 0)
}
