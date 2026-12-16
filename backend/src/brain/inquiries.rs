use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::db::Pool;

use super::evidence::{
    self, Evidence, EvidenceInput, RESOLVE_EVIDENCE_COLUMNS, RESOLVE_EVIDENCE_JOINS,
};
use super::{Error, Tx};

#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize, sqlx::Type, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub enum InquiryPriority {
    Low,
    #[default]
    Normal,
    High,
}

#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize, sqlx::Type, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub enum InquiryStatus {
    #[default]
    Open,
    Investigating,
    Resolved,
    Dismissed,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
pub struct OpenInquiryInput {
    pub id: Option<Uuid>,
    pub question: String,
    #[serde(default)]
    pub context: String,
    #[serde(default)]
    pub priority: InquiryPriority,
    pub repository: Option<String>,
    pub collection_id: Option<Uuid>,
    #[serde(default)]
    pub applicability: Vec<String>,
    #[serde(default)]
    pub evidence: Vec<EvidenceInput>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
pub struct UpdateInquiryInput {
    pub status: Option<InquiryStatus>,
    pub priority: Option<InquiryPriority>,
    pub resolution: Option<String>,
    pub resolved_memory_id: Option<Uuid>,
    #[serde(default)]
    pub append_evidence: Vec<EvidenceInput>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
pub struct ListInquiriesQuery {
    pub repository: Option<String>,
    pub collection_id: Option<Uuid>,
    pub status: Option<InquiryStatus>,
    pub priority: Option<InquiryPriority>,
    pub q: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct InquirySummary {
    pub id: Uuid,
    pub question: String,
    pub context: String,
    pub priority: InquiryPriority,
    pub status: InquiryStatus,
    pub repository_id: Option<Uuid>,
    pub repository: Option<String>,
    pub collection_id: Option<Uuid>,
    pub applicability: Vec<String>,
    pub resolution: Option<String>,
    pub resolved_memory_id: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub resolved_at: Option<DateTime<Utc>>,
    pub recorded_by: String,
    pub reflection_job_id: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct Inquiry {
    #[serde(flatten)]
    pub summary: InquirySummary,
    pub evidence: Vec<Evidence>,
}

pub async fn open(
    pool: &Pool,
    input: OpenInquiryInput,
    actor: &str,
    reflection_job_id: Option<i64>,
) -> Result<Inquiry, Error> {
    if input.question.trim().is_empty() {
        return Err(Error::Invalid("inquiry question is required"));
    }
    if input.repository.is_some() && input.collection_id.is_some() {
        return Err(Error::Invalid("choose a repository or a collection scope"));
    }
    let id = input.id.unwrap_or_else(Uuid::new_v4);
    let mut tx = pool.begin().await?;
    let inserted = sqlx::query_as::<_, InquirySummary>(
        "INSERT INTO brain_inquiries
           (id, question, context, priority, status, repository_id, collection_id,
            applicability, recorded_by, reflection_job_id,owner_id)
         SELECT $1, $2, $3, $4, 'open', repo.repo_id, $6, $7, $8, $9,tenant_root($10)
           FROM (SELECT $5::text AS name) scope
           LEFT JOIN repo_runtime_state repo ON repo.repo_name = scope.name
          WHERE (scope.name IS NULL OR repo.exists)
            AND ($6 IS NULL OR EXISTS (SELECT 1 FROM meta_repos WHERE id = $6))
         ON CONFLICT (id) DO NOTHING
         RETURNING id, question, context, priority, status, repository_id,
                   $5::text AS repository, collection_id, applicability, resolution,
                   resolved_memory_id, created_at, updated_at, resolved_at,
                   recorded_by, reflection_job_id",
    )
    .bind(id)
    .bind(input.question.trim())
    .bind(input.context.trim())
    .bind(input.priority)
    .bind(&input.repository)
    .bind(input.collection_id)
    .bind(&input.applicability)
    .bind(actor)
    .bind(reflection_job_id)
    .bind(crate::tenant::current())
    .fetch_optional(&mut *tx)
    .await?;
    let Some(summary) = inserted else {
        let exists: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM visible_inquiries($2) WHERE id = $1)")
                .bind(id)
                .bind(crate::tenant::current())
                .fetch_one(&mut *tx)
                .await?;
        return Err(if exists {
            Error::Conflict
        } else {
            Error::Invalid("unknown inquiry repository or collection scope")
        });
    };
    append_evidence_rows(&mut tx, id, 0, input.evidence).await?;
    let evidence = load_inquiry_evidence(&mut tx, id).await?;
    tx.commit().await?;
    Ok(Inquiry { summary, evidence })
}

pub async fn update(pool: &Pool, id: Uuid, input: UpdateInquiryInput) -> Result<Inquiry, Error> {
    let mut tx = pool.begin().await?;
    if let Some(memory_id) = input.resolved_memory_id {
        let exists: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM visible_memories($2) WHERE id = $1)")
                .bind(memory_id)
                .bind(crate::tenant::current())
                .fetch_one(&mut *tx)
                .await?;
        if !exists {
            return Err(Error::Invalid("resolved_memory_id does not exist"));
        }
    }
    let mark_resolved = matches!(
        input.status,
        Some(InquiryStatus::Resolved | InquiryStatus::Dismissed)
    );
    let summary = sqlx::query_as::<_, InquirySummary>(
        "UPDATE brain_inquiries q
            SET status = COALESCE($2, q.status),
                priority = COALESCE($3, q.priority),
                resolution = COALESCE($4, q.resolution),
                resolved_memory_id = COALESCE($5, q.resolved_memory_id),
                resolved_at = CASE WHEN $6 THEN COALESCE(q.resolved_at, NOW()) ELSE q.resolved_at END,
                updated_at = NOW()
          WHERE q.id = $1 AND owner_visible(q.owner_id,$7)
         RETURNING q.id, q.question, q.context, q.priority, q.status, q.repository_id,
                   (SELECT repo_name FROM repo_runtime_state WHERE repo_id = q.repository_id) AS repository,
                   q.collection_id, q.applicability, q.resolution, q.resolved_memory_id,
                   q.created_at, q.updated_at, q.resolved_at, q.recorded_by, q.reflection_job_id",
    )
    .bind(id)
    .bind(input.status)
    .bind(input.priority)
    .bind(input.resolution.as_deref().map(str::trim).filter(|s| !s.is_empty()))
    .bind(input.resolved_memory_id)
    .bind(mark_resolved)
    .bind(crate::tenant::current()).fetch_optional(&mut *tx)
    .await?
    .ok_or(Error::NotFound)?;

    if !input.append_evidence.is_empty() {
        let next_ordinal: i32 = sqlx::query_scalar(
            "SELECT COALESCE(MAX(ordinal) + 1, 0) FROM brain_inquiry_evidence WHERE inquiry_id = $1",
        )
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
        append_evidence_rows(&mut tx, id, next_ordinal, input.append_evidence).await?;
    }
    let evidence = load_inquiry_evidence(&mut tx, id).await?;
    tx.commit().await?;
    Ok(Inquiry { summary, evidence })
}

pub async fn get(pool: &Pool, id: Uuid) -> Result<Inquiry, Error> {
    let mut tx = pool.begin().await?;
    let summary = sqlx::query_as::<_, InquirySummary>(
        "SELECT q.id, q.question, q.context, q.priority, q.status, q.repository_id,
                repo.repo_name AS repository, q.collection_id, q.applicability, q.resolution,
                q.resolved_memory_id, q.created_at, q.updated_at, q.resolved_at,
                q.recorded_by, q.reflection_job_id
         FROM visible_inquiries($2) q
         LEFT JOIN repo_runtime_state repo ON repo.repo_id = q.repository_id
         WHERE q.id = $1",
    )
    .bind(id)
    .bind(crate::tenant::current())
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(Error::NotFound)?;
    let evidence = load_inquiry_evidence(&mut tx, id).await?;
    tx.commit().await?;
    Ok(Inquiry { summary, evidence })
}

pub async fn list(pool: &Pool, query: ListInquiriesQuery) -> Result<Vec<InquirySummary>, Error> {
    let rows = sqlx::query_as::<_, InquirySummary>(
        "WITH term AS (SELECT websearch_to_tsquery('simple', $1) AS value)
         SELECT q.id, q.question, q.context, q.priority, q.status, q.repository_id,
                repo.repo_name AS repository, q.collection_id, q.applicability, q.resolution,
                q.resolved_memory_id, q.created_at, q.updated_at, q.resolved_at,
                q.recorded_by, q.reflection_job_id
         FROM visible_inquiries($8) q
         CROSS JOIN term
         LEFT JOIN repo_runtime_state repo ON repo.repo_id = q.repository_id
         WHERE (term.value IS NULL OR q.search_document @@ term.value)
           AND ($2 IS NULL OR repo.repo_name = $2)
           AND ($3 IS NULL OR q.collection_id = $3)
           AND ($4 IS NULL OR q.status = $4)
           AND ($5 IS NULL OR q.priority = $5)
         ORDER BY CASE q.status WHEN 'open' THEN 0 WHEN 'investigating' THEN 1 ELSE 2 END,
                  CASE q.priority WHEN 'high' THEN 0 WHEN 'normal' THEN 1 ELSE 2 END,
                  ts_rank(q.search_document, term.value) DESC NULLS LAST,
                  q.updated_at DESC, q.id
         LIMIT $6 OFFSET $7",
    )
    .bind(query.q.as_deref().map(str::trim).filter(|s| !s.is_empty()))
    .bind(query.repository)
    .bind(query.collection_id)
    .bind(query.status)
    .bind(query.priority)
    .bind(query.limit.unwrap_or(25).clamp(1, 100))
    .bind(query.offset.unwrap_or(0).max(0))
    .bind(crate::tenant::current())
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

async fn append_evidence_rows(
    tx: &mut Tx<'_>,
    inquiry_id: Uuid,
    start_ordinal: i32,
    items: Vec<EvidenceInput>,
) -> Result<(), Error> {
    for (offset, item) in items.into_iter().enumerate() {
        let cols = item.source.columns();
        let fingerprint = evidence::validate_source(tx, &cols).await?;
        let ordinal = start_ordinal
            .checked_add(i32::try_from(offset).map_err(|_| Error::Invalid("too many sources"))?)
            .ok_or(Error::Invalid("too many sources"))?;
        sqlx::query(
            "INSERT INTO brain_inquiry_evidence
               (inquiry_id, ordinal, role, source_kind, source_id, source_position,
                block_ordinal, source_fingerprint, unavailable_reason)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
        )
        .bind(inquiry_id)
        .bind(ordinal)
        .bind(item.role)
        .bind(cols.kind)
        .bind(cols.source_id)
        .bind(cols.position)
        .bind(cols.block_ordinal)
        .bind(fingerprint)
        .bind(cols.reason)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

async fn load_inquiry_evidence(
    tx: &mut Tx<'_>,
    inquiry_id: Uuid,
) -> Result<Vec<Evidence>, sqlx::Error> {
    let sql = format!(
        "WITH evidence_scope(scope) AS (VALUES ($2::text))
         SELECT {RESOLVE_EVIDENCE_COLUMNS}
         FROM brain_inquiry_evidence x
         {RESOLVE_EVIDENCE_JOINS}
         WHERE x.inquiry_id = $1 ORDER BY x.ordinal"
    );
    sqlx::query_as::<_, Evidence>(&sql)
        .bind(inquiry_id)
        .bind(crate::tenant::current())
        .fetch_all(&mut **tx)
        .await
}
