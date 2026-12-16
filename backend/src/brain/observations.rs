//! Structured repository and execution observations captured by Brain active
//! cognition (Phase 5) and referenced as durable evidence locators.

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::db::Pool;

use super::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ObservationKind {
    RepositoryObservation,
    ExecutionObservation,
}

impl ObservationKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::RepositoryObservation => "repository_observation",
            Self::ExecutionObservation => "execution_observation",
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct RecordObservationInput {
    pub kind: ObservationKind,
    pub repository: Option<String>,
    pub commit_sha: Option<String>,
    #[serde(default)]
    pub dirty: bool,
    pub file_path: Option<String>,
    pub command: Option<String>,
    pub exit_code: Option<i32>,
    pub summary: String,
    #[serde(default)]
    pub output_excerpt: String,
    pub inquiry_id: Option<Uuid>,
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct Observation {
    pub id: Uuid,
    pub kind: String,
    pub repository: Option<String>,
    pub commit_sha: Option<String>,
    pub dirty: bool,
    pub file_path: Option<String>,
    pub command: Option<String>,
    pub exit_code: Option<i32>,
    pub summary: String,
    pub output_excerpt: String,
    pub cognition_session_uuid: Option<Uuid>,
    pub inquiry_id: Option<Uuid>,
    pub created_at: DateTime<Utc>,
}

pub async fn record(
    pool: &Pool,
    input: RecordObservationInput,
    cognition_session_uuid: Option<Uuid>,
) -> Result<Observation, Error> {
    let summary = input.summary.trim();
    if summary.is_empty() {
        return Err(Error::Invalid("observation summary is required"));
    }
    let id = Uuid::new_v4();
    if let Some(id) = input.inquiry_id {
        if !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM visible_inquiries($1) WHERE id=$2)",
        )
        .bind(crate::tenant::current())
        .bind(id)
        .fetch_one(pool)
        .await?
        {
            return Err(Error::NotFound);
        }
    }
    let excerpt: String = input.output_excerpt.chars().take(4000).collect();
    let obs: Observation = sqlx::query_as(
        "INSERT INTO brain_observations (
             id, kind, repository, commit_sha, dirty, file_path, command,
             exit_code, summary, output_excerpt, cognition_session_uuid, inquiry_id, owner_id
         )
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, tenant_root($13))
         RETURNING id, kind, repository, commit_sha, dirty, file_path, command,
                   exit_code, summary, output_excerpt, cognition_session_uuid,
                   inquiry_id, created_at",
    )
    .bind(id)
    .bind(input.kind.as_str())
    .bind(input.repository.as_deref().map(str::trim))
    .bind(input.commit_sha.as_deref().map(str::trim))
    .bind(input.dirty)
    .bind(input.file_path.as_deref().map(str::trim))
    .bind(input.command.as_deref().map(str::trim))
    .bind(input.exit_code)
    .bind(summary)
    .bind(excerpt)
    .bind(cognition_session_uuid)
    .bind(input.inquiry_id)
    .bind(crate::tenant::current())
    .fetch_one(pool)
    .await?;
    Ok(obs)
}

#[derive(Debug, Default, Clone, Deserialize, Serialize, JsonSchema)]
pub struct RepoCiStatusQuery {
    /// Optional repository name filter. Omit to inspect all active repositories.
    pub repository: Option<String>,
    /// Maximum recent DORA deployments returned (default 15, max 50).
    pub limit: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct RepoCiStateView {
    pub repo_name: String,
    pub branch: Option<String>,
    pub head_sha: Option<String>,
    pub head_subject: Option<String>,
    pub head_committed_at: Option<DateTime<Utc>>,
    pub ci_state: Option<String>,
    pub ci_branch: Option<String>,
    pub ci_run_url: Option<String>,
    pub ci_run_updated_at: Option<DateTime<Utc>>,
    pub ci_checked_at: Option<DateTime<Utc>>,
    pub ci_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct DeploymentOutcomeView {
    pub id: Uuid,
    pub repo_name: String,
    pub source_key: String,
    pub revision: String,
    pub deployed_at: DateTime<Utc>,
    pub source_url: String,
    pub outcome: String,
    pub failed_at: Option<DateTime<Utc>>,
    pub recovered_at: Option<DateTime<Utc>>,
    pub rework: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepoCiStatusResponse {
    pub repositories: Vec<RepoCiStateView>,
    pub deployments: Vec<DeploymentOutcomeView>,
}

/// Read-only view of Sulion's polled GitHub Actions CI status and DORA
/// deployment outcomes from Postgres, enabling read-only Brain investigations
/// to verify deployment results without needing GitHub credentials.
pub async fn query_repo_ci_status(
    pool: &Pool,
    query: &RepoCiStatusQuery,
) -> Result<RepoCiStatusResponse, Error> {
    let repo = query
        .repository
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let limit = query.limit.unwrap_or(15).clamp(1, 50);

    let repositories: Vec<RepoCiStateView> = sqlx::query_as(
        "SELECT repo_name, branch, head_sha, head_subject, head_committed_at,
                ci_state, ci_branch, ci_run_url, ci_run_updated_at, ci_checked_at, ci_error
           FROM repo_runtime_state
          WHERE exists = TRUE
            AND ($1::text IS NULL OR repo_name = $1)
          ORDER BY repo_name
          LIMIT 50",
    )
    .bind(repo)
    .fetch_all(pool)
    .await?;

    let deployments: Vec<DeploymentOutcomeView> = sqlx::query_as(
        "SELECT id, repo_name, source_key, revision, deployed_at, source_url,
                outcome, failed_at, recovered_at, rework
           FROM dora_deployments
          WHERE ($1::text IS NULL OR repo_name = $1)
          ORDER BY deployed_at DESC
          LIMIT $2",
    )
    .bind(repo)
    .bind(limit)
    .fetch_all(pool)
    .await?;

    Ok(RepoCiStatusResponse {
        repositories,
        deployments,
    })
}
