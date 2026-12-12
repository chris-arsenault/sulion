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
    let excerpt: String = input.output_excerpt.chars().take(4000).collect();
    let obs: Observation = sqlx::query_as(
        "INSERT INTO brain_observations (
             id, kind, repository, commit_sha, dirty, file_path, command,
             exit_code, summary, output_excerpt, cognition_session_uuid, inquiry_id
         )
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)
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
    .fetch_one(pool)
    .await?;
    Ok(obs)
}
