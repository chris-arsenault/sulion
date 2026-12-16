use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::db::Pool;

pub mod activity;
pub mod cognition;
pub mod control;
mod effective;
pub mod effectiveness;
pub mod episodes;
mod evidence;
pub mod harness_files;
pub mod inquiries;
pub mod observations;
pub mod reconcile;
pub mod reflection;
pub mod schedules;

pub use effective::{
    effective_knowledge, effective_knowledge_with_options, EffectiveKnowledge, EffectiveMemory,
    EffectiveQuery, RecallContext, RevisionRef,
};
pub use evidence::{Evidence, EvidenceInput, EvidenceRole, EvidenceSource};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, sqlx::Type, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub enum KnowledgeKind {
    Fact,
    Lesson,
    Pattern,
    Antipattern,
    Decision,
    Guidance,
    Hypothesis,
    Episode,
    Blurb,
    Procedure,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, sqlx::Type, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub enum Authority {
    Observation,
    Inference,
    User,
    Project,
}

#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize, sqlx::Type, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub enum KnowledgeState {
    #[default]
    Active,
    Archived,
    Invalidated,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, JsonSchema)]
pub struct RevisionInput {
    pub kind: KnowledgeKind,
    pub title: String,
    pub body: String,
    pub authority: Authority,
    #[serde(default)]
    pub mandatory: bool,
    pub confidence: Option<f32>,
    pub repository: Option<String>,
    pub collection_id: Option<Uuid>,
    #[serde(default)]
    pub applicability: Vec<String>,
    #[serde(default)]
    pub state: KnowledgeState,
    pub valid_from: Option<DateTime<Utc>>,
    pub valid_until: Option<DateTime<Utc>>,
    pub change_reason: Option<String>,
    pub evidence: Option<Vec<EvidenceInput>>,
    pub relations: Option<Vec<Relation>>,
}

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct Revision {
    pub memory_id: Uuid,
    pub revision: i64,
    pub kind: KnowledgeKind,
    pub title: String,
    pub body: String,
    pub authority: Authority,
    pub mandatory: bool,
    pub confidence: Option<f32>,
    pub repository_id: Option<Uuid>,
    pub repository: Option<String>,
    pub collection_id: Option<Uuid>,
    pub applicability: Vec<String>,
    pub state: KnowledgeState,
    pub valid_from: DateTime<Utc>,
    pub valid_until: Option<DateTime<Utc>>,
    pub recorded_at: DateTime<Utc>,
    pub recorded_by: String,
    pub reflection_job_id: Option<i64>,
    pub change_reason: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Memory {
    #[serde(flatten)]
    pub revision: Revision,
    pub evidence: Vec<Evidence>,
    pub relations: Vec<Relation>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, sqlx::Type, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub enum RelationKind {
    Equivalent,
    Reinforces,
    Complements,
    Specializes,
    Refines,
    Contradicts,
    Supersedes,
    DerivedFrom,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, JsonSchema, sqlx::FromRow)]
pub struct Relation {
    pub kind: RelationKind,
    pub target_id: Uuid,
    pub target_revision: i64,
}

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct RelatedEdge {
    pub kind: RelationKind,
    pub memory_id: Uuid,
    pub revision: i64,
    pub knowledge_kind: KnowledgeKind,
    pub title: String,
    pub authority: Authority,
    pub state: KnowledgeState,
}

#[derive(Debug, Serialize)]
pub struct RelatedMemories {
    pub memory_id: Uuid,
    pub revision: i64,
    pub outgoing: Vec<RelatedEdge>,
    pub incoming: Vec<RelatedEdge>,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Invalid(&'static str),
    #[error("memory or revision not found")]
    NotFound,
    #[error("the memory already exists or its current revision has changed")]
    Conflict,
    #[error(transparent)]
    Storage(#[from] sqlx::Error),
}

type Tx<'a> = Transaction<'a, Postgres>;

pub async fn save(
    pool: &Pool,
    id: Uuid,
    expected_revision: Option<i64>,
    input: RevisionInput,
    actor: &str,
) -> Result<Memory, Error> {
    save_with_job(pool, id, expected_revision, input, actor, None).await
}

pub async fn save_with_job(
    pool: &Pool,
    id: Uuid,
    expected_revision: Option<i64>,
    input: RevisionInput,
    actor: &str,
    reflection_job_id: Option<i64>,
) -> Result<Memory, Error> {
    let mut tx = pool.begin().await?;
    let stored = save_revision(
        &mut tx,
        id,
        expected_revision,
        input,
        actor,
        reflection_job_id,
    )
    .await?;
    let (evidence, relations) = load_links(&mut tx, id, stored.revision).await?;
    tx.commit().await?;
    Ok(Memory {
        revision: stored,
        evidence,
        relations,
    })
}

/// Add a semantic relation to an existing memory by creating the next revision
/// with the existing content, evidence, and relations preserved.
pub async fn link(
    pool: &Pool,
    id: Uuid,
    expected_revision: i64,
    relation: Relation,
    change_reason: Option<String>,
    actor: &str,
    reflection_job_id: Option<i64>,
) -> Result<Memory, Error> {
    let mut tx = pool.begin().await?;
    let current = sqlx::query_as::<_, Revision>(
        "SELECT r.*, repo.repo_name AS repository
         FROM brain_memories m JOIN brain_revisions r ON (r.memory_id, r.revision) = (m.id, m.head_revision)
         LEFT JOIN repo_runtime_state repo ON repo.repo_id = r.repository_id
         WHERE m.id = $1 AND owner_visible(owner_id,$2) FOR UPDATE OF m",
    )
    .bind(id)
    .bind(crate::tenant::current()).fetch_optional(&mut *tx)
    .await?
    .ok_or(Error::NotFound)?;
    if current.revision != expected_revision {
        return Err(Error::Conflict);
    }
    let mut relations = sqlx::query_as::<_, Relation>(
        "SELECT kind, target_id, target_revision FROM brain_relations
         WHERE (memory_id, revision) = ($1, $2) ORDER BY kind, target_id, target_revision",
    )
    .bind(id)
    .bind(current.revision)
    .fetch_all(&mut *tx)
    .await?;
    if relations.contains(&relation) {
        return Err(Error::Invalid(
            "unknown, duplicate, or self-related revision",
        ));
    }
    relations.push(relation);
    let input = RevisionInput {
        kind: current.kind,
        title: current.title,
        body: current.body,
        authority: current.authority,
        mandatory: current.mandatory,
        confidence: current.confidence,
        repository: current.repository,
        collection_id: current.collection_id,
        applicability: current.applicability,
        state: current.state,
        valid_from: Some(current.valid_from),
        valid_until: current.valid_until,
        change_reason,
        evidence: None,
        relations: Some(relations),
    };
    let stored = save_revision(
        &mut tx,
        id,
        Some(expected_revision),
        input,
        actor,
        reflection_job_id,
    )
    .await?;
    let (evidence, relations) = load_links(&mut tx, id, stored.revision).await?;
    tx.commit().await?;
    Ok(Memory {
        revision: stored,
        evidence,
        relations,
    })
}

pub async fn related(
    pool: &Pool,
    id: Uuid,
    revision: Option<i64>,
) -> Result<RelatedMemories, Error> {
    let rev: i64 = sqlx::query_scalar(
        "SELECT r.revision
         FROM visible_memories($3) m JOIN brain_revisions r ON r.memory_id = m.id
         WHERE m.id = $1 AND r.revision = COALESCE($2, m.head_revision)",
    )
    .bind(id)
    .bind(revision)
    .bind(crate::tenant::current())
    .fetch_optional(pool)
    .await?
    .ok_or(Error::NotFound)?;
    let outgoing = sqlx::query_as::<_, RelatedEdge>(
        "SELECT rel.kind, r.memory_id, r.revision, r.kind AS knowledge_kind,
                r.title, r.authority, r.state
         FROM brain_relations rel
         JOIN brain_revisions r ON (r.memory_id, r.revision) = (rel.target_id, rel.target_revision)
         WHERE r.memory_id IN(SELECT id FROM visible_memories($3)) AND (rel.memory_id, rel.revision) = ($1, $2)
         ORDER BY rel.kind, r.memory_id, r.revision",
    )
    .bind(id)
    .bind(rev)
    .bind(crate::tenant::current()).fetch_all(pool)
    .await?;
    let incoming = sqlx::query_as::<_, RelatedEdge>(
        "SELECT rel.kind, r.memory_id, r.revision, r.kind AS knowledge_kind,
                r.title, r.authority, r.state
         FROM brain_relations rel
         JOIN brain_revisions r ON (r.memory_id, r.revision) = (rel.memory_id, rel.revision)
         WHERE r.memory_id IN(SELECT id FROM visible_memories($3)) AND (rel.target_id, rel.target_revision) = ($1, $2)
         ORDER BY rel.kind, r.memory_id, r.revision",
    )
    .bind(id)
    .bind(rev)
    .bind(crate::tenant::current()).fetch_all(pool)
    .await?;
    Ok(RelatedMemories {
        memory_id: id,
        revision: rev,
        outgoing,
        incoming,
    })
}

async fn save_revision(
    tx: &mut Tx<'_>,
    id: Uuid,
    expected_revision: Option<i64>,
    input: RevisionInput,
    actor: &str,
    reflection_job_id: Option<i64>,
) -> Result<Revision, Error> {
    input.validate()?;
    let revision = advance_head(tx, id, expected_revision).await?;
    let stored = insert_revision(tx, id, revision, &input, actor, reflection_job_id).await?;
    evidence::write(tx, id, revision, input.evidence).await?;
    write_relations(tx, id, revision, input.relations).await?;
    Ok(stored)
}

impl RevisionInput {
    fn validate(&self) -> Result<(), Error> {
        if self.title.trim().is_empty() || self.body.trim().is_empty() {
            return Err(Error::Invalid("title and body are required"));
        }
        if self.repository.is_some() && self.collection_id.is_some() {
            return Err(Error::Invalid("choose a repository or a collection scope"));
        }
        if self.mandatory
            && !(matches!(self.kind, KnowledgeKind::Guidance)
                && matches!(self.authority, Authority::User | Authority::Project))
        {
            return Err(Error::Invalid(
                "mandatory guidance requires user or project authority",
            ));
        }
        if self
            .confidence
            .is_some_and(|value| !(0.0..=1.0).contains(&value))
        {
            return Err(Error::Invalid("confidence must be between 0 and 1"));
        }
        Ok(())
    }
}

async fn advance_head(tx: &mut Tx<'_>, id: Uuid, expected: Option<i64>) -> Result<i64, Error> {
    if let Some(expected) = expected {
        let head = sqlx::query_scalar::<_, i64>(
            "SELECT head_revision FROM brain_memories WHERE id = $1 AND owner_visible(owner_id,$2) FOR UPDATE",
        )
        .bind(id)
        .bind(crate::tenant::current()).fetch_optional(&mut **tx)
        .await?
        .ok_or(Error::NotFound)?;
        if head != expected {
            return Err(Error::Conflict);
        }
        return Ok(sqlx::query_scalar(
            "UPDATE brain_memories SET head_revision = head_revision + 1 WHERE id = $1 RETURNING head_revision",
        )
        .bind(id)
        .fetch_one(&mut **tx)
        .await?);
    }
    sqlx::query_scalar(
        "INSERT INTO brain_memories (id, head_revision,owner_id) VALUES ($1, 1,tenant_root($2))
         ON CONFLICT (id) DO NOTHING RETURNING head_revision",
    )
    .bind(id)
    .bind(crate::tenant::current())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Conflict)
}

async fn insert_revision(
    tx: &mut Tx<'_>,
    id: Uuid,
    revision: i64,
    input: &RevisionInput,
    actor: &str,
    reflection_job_id: Option<i64>,
) -> Result<Revision, Error> {
    let stored = sqlx::query_as::<_, Revision>(
        "INSERT INTO brain_revisions
           (memory_id, revision, kind, title, body, authority, mandatory, confidence,
            repository_id, collection_id, applicability, state, valid_from, valid_until,
            recorded_by, change_reason, reflection_job_id)
         SELECT $1, $2, $3, $4, $5, $6, $7, $8, repo.repo_id, $10, $11, $12,
                COALESCE($13, NOW()), $14, $15, $16, $17
           FROM (SELECT $9::text AS name) scope
           LEFT JOIN repo_runtime_state repo ON repo.repo_name = scope.name
          WHERE (scope.name IS NULL OR repo.exists
                  OR EXISTS (SELECT 1 FROM brain_revisions WHERE memory_id = $1 AND revision = $2 - 1 AND repository_id = repo.repo_id))
            AND ($10 IS NULL OR EXISTS (SELECT 1 FROM meta_repos WHERE id = $10)
                  OR EXISTS (SELECT 1 FROM brain_revisions WHERE memory_id = $1 AND revision = $2 - 1 AND collection_id = $10))
            AND ($14 IS NULL OR $14 > COALESCE($13, NOW()))
         RETURNING *, $9::text AS repository",
    )
    .bind(id)
    .bind(revision)
    .bind(input.kind)
    .bind(input.title.trim())
    .bind(input.body.trim())
    .bind(input.authority)
    .bind(input.mandatory)
    .bind(input.confidence)
    .bind(&input.repository)
    .bind(input.collection_id)
    .bind(&input.applicability)
    .bind(input.state)
    .bind(input.valid_from)
    .bind(input.valid_until)
    .bind(actor)
    .bind(&input.change_reason)
    .bind(reflection_job_id)
    .fetch_optional(&mut **tx)
    .await?;
    stored.ok_or(Error::Invalid("unknown scope or invalid validity interval"))
}

async fn write_relations(
    tx: &mut Tx<'_>,
    id: Uuid,
    revision: i64,
    relations: Option<Vec<Relation>>,
) -> Result<(), Error> {
    let Some(relations) = relations else {
        sqlx::query(
            "INSERT INTO brain_relations
             SELECT memory_id, $2, kind, target_id, target_revision
             FROM brain_relations WHERE memory_id = $1 AND revision = $2 - 1",
        )
        .bind(id)
        .bind(revision)
        .execute(&mut **tx)
        .await?;
        return Ok(());
    };
    for relation in relations {
        let inserted = sqlx::query(
            "INSERT INTO brain_relations (memory_id, revision, kind, target_id, target_revision)
             SELECT $1, $2, $3, memory_id, revision FROM brain_revisions
             WHERE memory_id IN(SELECT id FROM visible_memories($6)) AND (memory_id, revision) = ($4, $5) AND (memory_id, revision) <> ($1, $2)
             ON CONFLICT DO NOTHING",
        )
        .bind(id)
        .bind(revision)
        .bind(relation.kind)
        .bind(relation.target_id)
        .bind(relation.target_revision)
        .bind(crate::tenant::current()).execute(&mut **tx)
        .await?;
        if inserted.rows_affected() == 0 {
            return Err(Error::Invalid(
                "unknown, duplicate, or self-related revision",
            ));
        }
    }
    Ok(())
}

pub async fn get(pool: &Pool, id: Uuid, revision: Option<i64>) -> Result<Memory, Error> {
    let mut tx = pool.begin().await?;
    let revision = sqlx::query_as::<_, Revision>(
        "SELECT r.*, repo.repo_name AS repository
         FROM visible_memories($3) m JOIN brain_revisions r ON r.memory_id = m.id
         LEFT JOIN repo_runtime_state repo ON repo.repo_id = r.repository_id
         WHERE m.id = $1 AND r.revision = COALESCE($2, m.head_revision)",
    )
    .bind(id)
    .bind(revision)
    .bind(crate::tenant::current())
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(Error::NotFound)?;
    let (evidence, relations) = load_links(&mut tx, id, revision.revision).await?;
    tx.commit().await?;
    Ok(Memory {
        revision,
        evidence,
        relations,
    })
}

async fn load_links(
    tx: &mut Tx<'_>,
    id: Uuid,
    revision: i64,
) -> Result<(Vec<Evidence>, Vec<Relation>), Error> {
    let evidence = evidence::load(tx, id, revision).await?;
    let relations = sqlx::query_as::<_, Relation>(
        "SELECT kind, target_id, target_revision FROM brain_relations
         WHERE (memory_id, revision) = ($1, $2) ORDER BY kind, target_id, target_revision",
    )
    .bind(id)
    .bind(revision)
    .fetch_all(&mut **tx)
    .await?;
    Ok((evidence, relations))
}

pub async fn history(
    pool: &Pool,
    id: Uuid,
    before: Option<i64>,
    limit: i64,
) -> Result<Vec<Revision>, sqlx::Error> {
    sqlx::query_as::<_, Revision>(
        "SELECT r.*, repo.repo_name AS repository FROM brain_revisions r
         LEFT JOIN repo_runtime_state repo ON repo.repo_id = r.repository_id
         WHERE memory_id = $1 AND memory_id IN(SELECT id FROM visible_memories($4)) AND ($2 IS NULL OR revision < $2)
         ORDER BY revision DESC LIMIT $3",
    )
    .bind(id)
    .bind(before)
    .bind(limit.clamp(1, 100))
    .bind(crate::tenant::current()).fetch_all(pool)
    .await
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
pub struct SearchQuery {
    pub q: Option<String>,
    pub kind: Option<KnowledgeKind>,
    pub authority: Option<Authority>,
    pub repository: Option<String>,
    pub collection_id: Option<Uuid>,
    pub state: Option<KnowledgeState>,
    pub valid_at: Option<DateTime<Utc>>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

pub async fn search(
    pool: &Pool,
    query: SearchQuery,
    semantic: Option<(&str, &str, f32)>,
) -> Result<Vec<Revision>, sqlx::Error> {
    let (vector, model, minimum_score) = match semantic {
        Some((vector, model, score)) => (Some(vector), Some(model), Some(score)),
        None => (None, None, None),
    };
    sqlx::query_as::<_, Revision>(
        "WITH term AS (SELECT websearch_to_tsquery('simple', $1) AS value),
         candidates AS (
            SELECT DISTINCT ON (r.memory_id) r.*
            FROM visible_memories($13) m JOIN brain_revisions r ON r.memory_id = m.id
            WHERE ($7::timestamptz IS NULL AND r.revision = m.head_revision)
               OR ($7::timestamptz IS NOT NULL AND tstzrange(r.valid_from, r.valid_until) @> $7)
            ORDER BY r.memory_id, r.revision DESC
         )
         SELECT r.*, repo.repo_name AS repository
         FROM candidates r
         CROSS JOIN term
         LEFT JOIN repo_runtime_state repo ON repo.repo_id = r.repository_id
         LEFT JOIN brain_embeddings e ON (e.memory_id, e.revision, e.model) = (r.memory_id, r.revision, $11)
         WHERE (($10::vector IS NULL AND (term.value IS NULL OR r.search_document @@ term.value))
                OR (e.embedding IS NOT NULL AND 1 - (e.embedding <=> $10::vector) >= $12))
           AND ($2 IS NULL OR r.kind = $2)
           AND ($3 IS NULL OR r.authority = $3)
           AND ($4 IS NULL OR repo.repo_name = $4)
           AND ($5 IS NULL OR r.collection_id = $5)
           AND r.state = COALESCE($6, 'active')
           AND (r.state <> 'active' OR $7 IS NOT NULL OR
                tstzrange(r.valid_from, r.valid_until) @> NOW())
         ORDER BY e.embedding <=> $10::vector ASC NULLS LAST,
                  ts_rank(r.search_document, term.value) DESC NULLS LAST, r.recorded_at DESC, r.memory_id
         LIMIT $8 OFFSET $9",
    )
    .bind(query.q.as_deref().map(str::trim).filter(|text| !text.is_empty()))
    .bind(query.kind)
    .bind(query.authority)
    .bind(query.repository)
    .bind(query.collection_id)
    .bind(query.state)
    .bind(query.valid_at)
    .bind(query.limit.unwrap_or(25).clamp(1, 100))
    .bind(query.offset.unwrap_or(0).max(0))
    .bind(vector)
    .bind(model)
    .bind(minimum_score)
    .bind(crate::tenant::current()).fetch_all(pool)
    .await
}
