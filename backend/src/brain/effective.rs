use serde::{Deserialize, Serialize};
use sqlx::types::Json;
use uuid::Uuid;

use crate::db::Pool;

use super::{Error, Revision};

#[derive(Debug, Default, Deserialize)]
pub struct EffectiveQuery {
    pub repository: Option<String>,
    pub collection_id: Option<Uuid>,
    #[serde(default)]
    pub applicability: Vec<String>,
    pub q: Option<String>,
    pub limit: Option<i64>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct RevisionRef {
    pub memory_id: Uuid,
    pub revision: i64,
}

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct EffectiveMemory {
    #[serde(flatten)]
    #[sqlx(flatten)]
    pub knowledge: Revision,
    pub conflicts: Json<Vec<RevisionRef>>,
}

#[derive(Debug, Default, Serialize)]
pub struct EffectiveKnowledge {
    pub mandatory: Vec<EffectiveMemory>,
    pub relevant: Vec<EffectiveMemory>,
}

/// Resolve authored relationships only after establishing whether both sides apply.
pub async fn effective_knowledge(
    pool: &Pool,
    query: EffectiveQuery,
) -> Result<EffectiveKnowledge, Error> {
    let (repository, collection) = resolve_context(pool, &query).await?;
    let rows: Vec<EffectiveMemory> = sqlx::query_as(include_str!("effective.sql"))
        .bind(repository)
        .bind(collection)
        .bind(query.applicability)
        .bind(query.q.as_deref().map(str::trim).filter(|q| !q.is_empty()))
        .bind(query.limit.unwrap_or(25).clamp(1, 100))
        .fetch_all(pool)
        .await?;
    let (mandatory, relevant) = rows.into_iter().partition(|row| row.knowledge.mandatory);
    Ok(EffectiveKnowledge {
        mandatory,
        relevant,
    })
}

async fn resolve_context(
    pool: &Pool,
    query: &EffectiveQuery,
) -> Result<(Option<Uuid>, Option<Uuid>), Error> {
    match (&query.repository, query.collection_id) {
        (Some(_), Some(_)) => Err(Error::Invalid(
            "choose a repository or a collection context",
        )),
        (Some(repository), None) => {
            let (id, collection): (Uuid, Option<Uuid>) = sqlx::query_as(
                "SELECT r.repo_id, m.meta_repo_id FROM repo_runtime_state r
                 LEFT JOIN meta_repo_members m ON m.repo_name = r.repo_name
                 WHERE r.repo_name = $1 AND r.exists",
            )
            .bind(repository)
            .fetch_optional(pool)
            .await?
            .ok_or(Error::Invalid("repository context is not registered"))?;
            Ok((Some(id), collection))
        }
        (None, Some(collection)) => {
            sqlx::query_scalar::<_, Uuid>("SELECT id FROM meta_repos WHERE id = $1")
                .bind(collection)
                .fetch_optional(pool)
                .await?
                .ok_or(Error::Invalid("collection context is not registered"))?;
            Ok((None, Some(collection)))
        }
        (None, None) => Ok((None, None)),
    }
}
