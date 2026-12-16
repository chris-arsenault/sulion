use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::db::Pool;

use super::evidence::{
    self, Evidence, EvidenceRole, EvidenceSource, RESOLVE_EVIDENCE_COLUMNS, RESOLVE_EVIDENCE_JOINS,
};
use super::{Error, RevisionRef, Tx};

#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize, sqlx::Type, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub enum EpisodeState {
    #[default]
    Open,
    Resolved,
    Archived,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
pub struct EpisodeEvidenceInput {
    pub role: EvidenceRole,
    pub source: EvidenceSource,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
pub struct CreateEpisodeInput {
    pub id: Option<Uuid>,
    pub title: String,
    pub summary: String,
    pub repository: Option<String>,
    pub collection_id: Option<Uuid>,
    #[serde(default)]
    pub state: EpisodeState,
    #[serde(default)]
    pub evidence: Vec<EpisodeEvidenceInput>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
pub struct UpdateEpisodeInput {
    pub title: Option<String>,
    pub summary: Option<String>,
    pub state: Option<EpisodeState>,
    #[serde(default)]
    pub append_evidence: Vec<EpisodeEvidenceInput>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
pub struct ListEpisodesQuery {
    pub repository: Option<String>,
    pub collection_id: Option<Uuid>,
    pub state: Option<EpisodeState>,
    pub q: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct EpisodeSummary {
    pub id: Uuid,
    pub title: String,
    pub summary: String,
    pub repository_id: Option<Uuid>,
    pub repository: Option<String>,
    pub collection_id: Option<Uuid>,
    pub state: EpisodeState,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub recorded_by: String,
    pub reflection_job_id: Option<i64>,
}

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct EpisodeEvidence {
    pub ordinal: i32,
    #[serde(flatten)]
    #[sqlx(flatten)]
    pub evidence: Evidence,
    pub note: Option<String>,
    pub added_at: DateTime<Utc>,
}

#[derive(Debug, Serialize)]
pub struct Episode {
    #[serde(flatten)]
    pub summary: EpisodeSummary,
    pub evidence: Vec<EpisodeEvidence>,
    pub derived_memories: Vec<RevisionRef>,
}

pub async fn create(
    pool: &Pool,
    input: CreateEpisodeInput,
    actor: &str,
    reflection_job_id: Option<i64>,
) -> Result<Episode, Error> {
    if input.title.trim().is_empty() || input.summary.trim().is_empty() {
        return Err(Error::Invalid("episode title and summary are required"));
    }
    if input.repository.is_some() && input.collection_id.is_some() {
        return Err(Error::Invalid("choose a repository or a collection scope"));
    }
    let id = input.id.unwrap_or_else(Uuid::new_v4);
    let mut tx = pool.begin().await?;
    let inserted = sqlx::query_as::<_, EpisodeSummary>(
        "INSERT INTO brain_episodes
           (id, title, summary, repository_id, collection_id, state, recorded_by, reflection_job_id,owner_id)
         SELECT $1, $2, $3, repo.repo_id, $5, $6, $7, $8,tenant_root($9)
           FROM (SELECT $4::text AS name) scope
           LEFT JOIN repo_runtime_state repo ON repo.repo_name = scope.name
          WHERE (scope.name IS NULL OR repo.exists)
            AND ($5 IS NULL OR EXISTS (SELECT 1 FROM meta_repos WHERE id = $5))
         ON CONFLICT (id) DO NOTHING
         RETURNING id, title, summary, repository_id, $4::text AS repository,
                   collection_id, state, created_at, updated_at, recorded_by, reflection_job_id",
    )
    .bind(id)
    .bind(input.title.trim())
    .bind(input.summary.trim())
    .bind(&input.repository)
    .bind(input.collection_id)
    .bind(input.state)
    .bind(actor)
    .bind(reflection_job_id)
    .bind(crate::tenant::current()).fetch_optional(&mut *tx)
    .await?;
    let Some(summary) = inserted else {
        // Distinguish duplicate ID from unknown scope.
        let exists: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM visible_episodes($2) WHERE id = $1)")
                .bind(id)
                .bind(crate::tenant::current())
                .fetch_one(&mut *tx)
                .await?;
        return Err(if exists {
            Error::Conflict
        } else {
            Error::Invalid("unknown episode repository or collection scope")
        });
    };
    append_evidence_rows(&mut tx, id, 0, input.evidence).await?;
    let (evidence, derived_memories) = load_episode_links(&mut tx, id).await?;
    tx.commit().await?;
    Ok(Episode {
        summary,
        evidence,
        derived_memories,
    })
}

pub async fn update(pool: &Pool, id: Uuid, input: UpdateEpisodeInput) -> Result<Episode, Error> {
    if let Some(title) = &input.title {
        if title.trim().is_empty() {
            return Err(Error::Invalid("episode title cannot be empty"));
        }
    }
    if let Some(summary) = &input.summary {
        if summary.trim().is_empty() {
            return Err(Error::Invalid("episode summary cannot be empty"));
        }
    }
    let mut tx = pool.begin().await?;
    let summary = sqlx::query_as::<_, EpisodeSummary>(
        "UPDATE brain_episodes e
            SET title = COALESCE($2, e.title),
                summary = COALESCE($3, e.summary),
                state = COALESCE($4, e.state),
                updated_at = NOW()
          WHERE e.id = $1 AND owner_visible(e.owner_id,$5)
         RETURNING e.id, e.title, e.summary, e.repository_id,
                   (SELECT repo_name FROM repo_runtime_state WHERE repo_id = e.repository_id) AS repository,
                   e.collection_id, e.state, e.created_at, e.updated_at,
                   e.recorded_by, e.reflection_job_id",
    )
    .bind(id)
    .bind(input.title.as_deref().map(str::trim))
    .bind(input.summary.as_deref().map(str::trim))
    .bind(input.state)
    .bind(crate::tenant::current()).fetch_optional(&mut *tx)
    .await?
    .ok_or(Error::NotFound)?;

    if !input.append_evidence.is_empty() {
        let next_ordinal: i32 = sqlx::query_scalar(
            "SELECT COALESCE(MAX(ordinal) + 1, 0) FROM brain_episode_evidence WHERE episode_id = $1",
        )
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
        append_evidence_rows(&mut tx, id, next_ordinal, input.append_evidence).await?;
    }
    let (evidence, derived_memories) = load_episode_links(&mut tx, id).await?;
    tx.commit().await?;
    Ok(Episode {
        summary,
        evidence,
        derived_memories,
    })
}

pub async fn get(pool: &Pool, id: Uuid) -> Result<Episode, Error> {
    let mut tx = pool.begin().await?;
    let summary = sqlx::query_as::<_, EpisodeSummary>(
        "SELECT e.id, e.title, e.summary, e.repository_id, repo.repo_name AS repository,
                e.collection_id, e.state, e.created_at, e.updated_at,
                e.recorded_by, e.reflection_job_id
         FROM visible_episodes($2) e
         LEFT JOIN repo_runtime_state repo ON repo.repo_id = e.repository_id
         WHERE e.id = $1",
    )
    .bind(id)
    .bind(crate::tenant::current())
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(Error::NotFound)?;
    let (evidence, derived_memories) = load_episode_links(&mut tx, id).await?;
    tx.commit().await?;
    Ok(Episode {
        summary,
        evidence,
        derived_memories,
    })
}

pub async fn list(pool: &Pool, query: ListEpisodesQuery) -> Result<Vec<EpisodeSummary>, Error> {
    let rows = sqlx::query_as::<_, EpisodeSummary>(
        "WITH term AS (SELECT websearch_to_tsquery('simple', $1) AS value)
         SELECT e.id, e.title, e.summary, e.repository_id, repo.repo_name AS repository,
                e.collection_id, e.state, e.created_at, e.updated_at,
                e.recorded_by, e.reflection_job_id
         FROM visible_episodes($7) e
         CROSS JOIN term
         LEFT JOIN repo_runtime_state repo ON repo.repo_id = e.repository_id
         WHERE (term.value IS NULL OR e.search_document @@ term.value)
           AND ($2 IS NULL OR repo.repo_name = $2)
           AND ($3 IS NULL OR e.collection_id = $3)
           AND ($4 IS NULL OR e.state = $4)
         ORDER BY ts_rank(e.search_document, term.value) DESC NULLS LAST,
                  e.updated_at DESC, e.id
         LIMIT $5 OFFSET $6",
    )
    .bind(query.q.as_deref().map(str::trim).filter(|s| !s.is_empty()))
    .bind(query.repository)
    .bind(query.collection_id)
    .bind(query.state)
    .bind(query.limit.unwrap_or(25).clamp(1, 100))
    .bind(query.offset.unwrap_or(0).max(0))
    .bind(crate::tenant::current())
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

async fn append_evidence_rows(
    tx: &mut Tx<'_>,
    episode_id: Uuid,
    start_ordinal: i32,
    items: Vec<EpisodeEvidenceInput>,
) -> Result<(), Error> {
    for (offset, item) in items.into_iter().enumerate() {
        if matches!(item.source, EvidenceSource::Episode { .. }) {
            return Err(Error::Invalid("an episode cannot cite another episode"));
        }
        let cols = item.source.columns();
        let fingerprint = evidence::validate_source(tx, &cols).await?;
        let ordinal = start_ordinal
            .checked_add(i32::try_from(offset).map_err(|_| Error::Invalid("too many sources"))?)
            .ok_or(Error::Invalid("too many sources"))?;
        sqlx::query(
            "INSERT INTO brain_episode_evidence
               (episode_id, ordinal, role, source_kind, source_id, source_position,
                block_ordinal, source_fingerprint, unavailable_reason, note)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
        )
        .bind(episode_id)
        .bind(ordinal)
        .bind(item.role)
        .bind(cols.kind)
        .bind(cols.source_id)
        .bind(cols.position)
        .bind(cols.block_ordinal)
        .bind(fingerprint)
        .bind(cols.reason)
        .bind(
            item.note
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty()),
        )
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

async fn load_episode_links(
    tx: &mut Tx<'_>,
    episode_id: Uuid,
) -> Result<(Vec<EpisodeEvidence>, Vec<RevisionRef>), sqlx::Error> {
    let sql = format!(
        "WITH evidence_scope(scope) AS (VALUES ($2::text))
         SELECT x.ordinal, x.note, x.added_at, {RESOLVE_EVIDENCE_COLUMNS}
         FROM brain_episode_evidence x
         {RESOLVE_EVIDENCE_JOINS}
         WHERE x.episode_id = $1 ORDER BY x.ordinal"
    );
    let evidence = sqlx::query_as::<_, EpisodeEvidence>(&sql)
        .bind(episode_id)
        .bind(crate::tenant::current())
        .fetch_all(&mut **tx)
        .await?;
    let derived_memories = sqlx::query_as::<_, RevisionRef>(
        "SELECT DISTINCT e.memory_id, e.revision
         FROM brain_evidence e
         JOIN visible_memories($2) m ON (m.id, m.head_revision) = (e.memory_id, e.revision)
         WHERE e.source_kind = 'episode' AND e.source_id = $1
         ORDER BY e.memory_id, e.revision",
    )
    .bind(episode_id)
    .bind(crate::tenant::current())
    .fetch_all(&mut **tx)
    .await?;
    Ok((evidence, derived_memories))
}
