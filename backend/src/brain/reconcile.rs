//! Phase 3 — Semantic candidate discovery and reconciliation.
//!
//! Embedding similarity proposes candidate pairs across active Brain memories;
//! it never merges, supersedes, or alters guidance automatically. A cognition
//! pass (or operator in the Brain UI) inspects each candidate pair and records
//! an explicit semantic relation, revision, inquiry, or `distinct` review.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::db::Pool;

use super::Error;

#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, JsonSchema)]
pub struct CandidateQuery {
    /// Minimum cosine similarity (default 0.72).
    pub min_similarity: Option<f32>,
    /// Optional repository filter (matches pairs where either side is global or in this repo).
    pub repository: Option<String>,
    /// Maximum pairs returned (default 20, max 50).
    pub limit: Option<i64>,
    /// Include pairs already reviewed at their current revisions.
    #[serde(default)]
    pub include_reviewed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct ReconciliationCandidate {
    pub similarity: f32,
    pub left_memory_id: Uuid,
    pub left_revision: i64,
    pub left_kind: String,
    pub left_authority: String,
    pub left_mandatory: bool,
    pub left_repository: Option<String>,
    pub left_title: String,
    pub left_body: String,
    pub left_applicability: Vec<String>,
    pub right_memory_id: Uuid,
    pub right_revision: i64,
    pub right_kind: String,
    pub right_authority: String,
    pub right_mandatory: bool,
    pub right_repository: Option<String>,
    pub right_title: String,
    pub right_body: String,
    pub right_applicability: Vec<String>,
}

/// Finds active current memory revision pairs with high cosine similarity in
/// `brain_embeddings` that share an overlapping scope and have neither an
/// explicit relation nor a recorded reconciliation review at these revisions.
pub async fn list_candidates(
    pool: &Pool,
    query: &CandidateQuery,
) -> Result<Vec<ReconciliationCandidate>, Error> {
    let min_sim = query.min_similarity.unwrap_or(0.72).clamp(0.3, 0.99);
    let limit = query.limit.unwrap_or(20).clamp(1, 50);

    let rows: Vec<ReconciliationCandidate> = sqlx::query_as(
        "SELECT (1.0 - (e1.embedding <=> e2.embedding))::real AS similarity,
                r1.memory_id AS left_memory_id,
                r1.revision AS left_revision,
                r1.kind AS left_kind,
                r1.authority AS left_authority,
                r1.mandatory AS left_mandatory,
                rep1.repo_name AS left_repository,
                r1.title AS left_title,
                r1.body AS left_body,
                r1.applicability AS left_applicability,
                r2.memory_id AS right_memory_id,
                r2.revision AS right_revision,
                r2.kind AS right_kind,
                r2.authority AS right_authority,
                r2.mandatory AS right_mandatory,
                rep2.repo_name AS right_repository,
                r2.title AS right_title,
                r2.body AS right_body,
                r2.applicability AS right_applicability
           FROM visible_memories($5) m1
           JOIN brain_revisions r1
             ON r1.memory_id = m1.id AND r1.revision = m1.head_revision
           JOIN brain_embeddings e1
             ON e1.memory_id = r1.memory_id AND e1.revision = r1.revision
           JOIN visible_memories($5) m2
             ON m1.id < m2.id
           JOIN brain_revisions r2
             ON r2.memory_id = m2.id AND r2.revision = m2.head_revision
           JOIN brain_embeddings e2
             ON e2.memory_id = r2.memory_id AND e2.revision = r2.revision AND e2.model = e1.model
           LEFT JOIN repo_runtime_state rep1 ON rep1.repo_id = r1.repository_id
           LEFT JOIN repo_runtime_state rep2 ON rep2.repo_id = r2.repository_id
          WHERE r1.state = 'active'
            AND r2.state = 'active'
            AND (r1.valid_until IS NULL OR r1.valid_until > NOW())
            AND (r2.valid_until IS NULL OR r2.valid_until > NOW())
            AND (
                r1.repository_id IS NULL
                OR r2.repository_id IS NULL
                OR r1.repository_id = r2.repository_id
                OR (r1.collection_id IS NOT NULL AND r1.collection_id = r2.collection_id)
            )
            AND ($1::text IS NULL OR rep1.repo_name = $1 OR rep2.repo_name = $1)
            AND (1.0 - (e1.embedding <=> e2.embedding)) >= $2
            AND NOT EXISTS (
                SELECT 1 FROM brain_relations rel
                 WHERE (rel.memory_id = r1.memory_id AND rel.revision = r1.revision
                        AND rel.target_id = r2.memory_id AND rel.target_revision = r2.revision)
                    OR (rel.memory_id = r2.memory_id AND rel.revision = r2.revision
                        AND rel.target_id = r1.memory_id AND rel.target_revision = r1.revision)
            )
            AND ($3::boolean OR NOT EXISTS (
                SELECT 1 FROM brain_reconciliation_reviews rev
                 WHERE rev.left_memory_id = r1.memory_id
                   AND rev.left_revision = r1.revision
                   AND rev.right_memory_id = r2.memory_id
                   AND rev.right_revision = r2.revision
            ))
          ORDER BY (e1.embedding <=> e2.embedding) ASC
          LIMIT $4",
    )
    .bind(query.repository.as_deref())
    .bind(min_sim)
    .bind(query.include_reviewed)
    .bind(limit)
    .bind(crate::tenant::current())
    .fetch_all(pool)
    .await?;

    Ok(rows)
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct MarkCandidateReviewedInput {
    pub left_memory_id: Uuid,
    pub left_revision: i64,
    pub right_memory_id: Uuid,
    pub right_revision: i64,
    /// Outcome recorded after comparison (e.g. `distinct`, `linked`, `superseded`, `inquiry_opened`).
    pub outcome: String,
}

pub async fn mark_reviewed(
    pool: &Pool,
    input: MarkCandidateReviewedInput,
    actor: &str,
) -> Result<(), Error> {
    if input.left_memory_id == input.right_memory_id {
        return Err(Error::Invalid("cannot compare a memory to itself"));
    }
    let outcome = input.outcome.trim();
    if outcome.is_empty() {
        return Err(Error::Invalid("reconciliation outcome is required"));
    }
    let (l_id, l_rev, r_id, r_rev) = if input.left_memory_id < input.right_memory_id {
        (
            input.left_memory_id,
            input.left_revision,
            input.right_memory_id,
            input.right_revision,
        )
    } else {
        (
            input.right_memory_id,
            input.right_revision,
            input.left_memory_id,
            input.left_revision,
        )
    };
    let written = sqlx::query(
        "INSERT INTO brain_reconciliation_reviews (
             left_memory_id, left_revision, right_memory_id, right_revision, outcome, reviewed_by
         )
         SELECT $1, $2, $3, $4, $5, $6
         WHERE (SELECT count(*) FROM visible_memories($7) WHERE id IN ($1,$3))=2
         ON CONFLICT (left_memory_id, left_revision, right_memory_id, right_revision) DO UPDATE
            SET outcome = EXCLUDED.outcome,
                reviewed_by = EXCLUDED.reviewed_by,
                reviewed_at = NOW()",
    )
    .bind(l_id)
    .bind(l_rev)
    .bind(r_id)
    .bind(r_rev)
    .bind(outcome)
    .bind(actor)
    .bind(crate::tenant::current())
    .execute(pool)
    .await?;
    if written.rows_affected() == 0 {
        return Err(Error::NotFound);
    }
    Ok(())
}
