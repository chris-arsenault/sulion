use std::collections::HashSet;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sqlx::types::Json;
use uuid::Uuid;

use crate::db::Pool;

use super::{Error, Revision};

#[derive(Debug, Default, Clone, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
pub struct EffectiveQuery {
    pub repository: Option<String>,
    pub collection_id: Option<Uuid>,
    #[serde(default)]
    pub applicability: Vec<String>,
    pub q: Option<String>,
    pub limit: Option<i64>,
    #[serde(default)]
    pub log_recall: Option<bool>,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct RecallContext {
    pub pty_session_id: Option<Uuid>,
    pub agent_session_uuid: Option<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, JsonSchema, sqlx::FromRow)]
pub struct RevisionRef {
    pub memory_id: Uuid,
    pub revision: i64,
}

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct EffectiveMemory {
    #[serde(flatten)]
    #[sqlx(flatten)]
    pub knowledge: Revision,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub score: Option<f32>,
    pub conflicts: Json<Vec<RevisionRef>>,
}

#[derive(Debug, Default, Serialize)]
pub struct EffectiveKnowledge {
    pub mandatory: Vec<EffectiveMemory>,
    pub relevant: Vec<EffectiveMemory>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recall_event_id: Option<Uuid>,
}

/// Resolve authored relationships only after establishing whether both sides apply.
pub async fn effective_knowledge(
    pool: &Pool,
    query: EffectiveQuery,
) -> Result<EffectiveKnowledge, Error> {
    effective_knowledge_with_options(pool, query, None, None).await
}

/// Resolve effective knowledge with optional hybrid semantic vector ranking and
/// recall delivery logging.
pub async fn effective_knowledge_with_options(
    pool: &Pool,
    query: EffectiveQuery,
    semantic: Option<(&str, &str, f32)>,
    recall_context: Option<RecallContext>,
) -> Result<EffectiveKnowledge, Error> {
    let (repository, collection) = resolve_context(pool, &query).await?;
    let trimmed_q = query
        .q
        .as_deref()
        .map(str::trim)
        .filter(|q| !q.is_empty())
        .map(str::to_owned);
    let (vector, model, min_score) = match semantic {
        Some((v, m, s)) => (Some(v), Some(m), Some(s)),
        None => (None, None, None),
    };
    let rows: Vec<EffectiveMemory> = sqlx::query_as(include_str!("effective.sql"))
        .bind(repository)
        .bind(collection)
        .bind(&query.applicability)
        .bind(trimmed_q.as_deref())
        .bind(query.limit.unwrap_or(25).clamp(1, 100))
        .bind(vector)
        .bind(model)
        .bind(min_score)
        .bind(crate::tenant::current())
        .fetch_all(pool)
        .await?;
    let (mandatory, mut relevant): (Vec<_>, Vec<_>) =
        rows.into_iter().partition(|row| row.knowledge.mandatory);
    dedupe_derived_synthesis(pool, &mandatory, &mut relevant).await?;

    let should_log = query.log_recall.unwrap_or(recall_context.is_some());
    let recall_event_id = if should_log {
        Some(
            log_recall_event(
                pool,
                recall_context.unwrap_or_default(),
                repository,
                collection,
                trimmed_q.as_deref(),
                &query.applicability,
                &mandatory,
                &relevant,
            )
            .await?,
        )
    } else {
        None
    };

    Ok(EffectiveKnowledge {
        mandatory,
        relevant,
        recall_event_id,
    })
}

/// Drops redundant global synthesized memories from `relevant` when a more
/// specific repo- or collection-scoped memory they `derived_from` is already
/// present in `mandatory` or `relevant` (unless the synthesis carries an
/// unresolved conflict). In sibling repos where the source memory is out of
/// scope, the global synthesis still surfaces normally.
async fn dedupe_derived_synthesis(
    pool: &Pool,
    mandatory: &[EffectiveMemory],
    relevant: &mut Vec<EffectiveMemory>,
) -> Result<(), sqlx::Error> {
    let scoped_ids: Vec<Uuid> = mandatory
        .iter()
        .chain(relevant.iter())
        .filter(|m| m.knowledge.repository_id.is_some() || m.knowledge.collection_id.is_some())
        .map(|m| m.knowledge.memory_id)
        .collect();
    if scoped_ids.is_empty() {
        return Ok(());
    }
    let global_candidates: Vec<Uuid> = relevant
        .iter()
        .filter(|m| {
            m.knowledge.repository_id.is_none()
                && m.knowledge.collection_id.is_none()
                && m.conflicts.0.is_empty()
        })
        .map(|m| m.knowledge.memory_id)
        .collect();
    if global_candidates.is_empty() {
        return Ok(());
    }
    let redundant: HashSet<Uuid> = sqlx::query_scalar(
        "SELECT DISTINCT rel.memory_id
           FROM brain_relations rel
           JOIN brain_memories m ON m.id = rel.memory_id AND m.head_revision = rel.revision
          WHERE rel.kind = 'derived_from'
            AND rel.memory_id = ANY($1)
            AND rel.target_id = ANY($2)",
    )
    .bind(&global_candidates)
    .bind(&scoped_ids)
    .fetch_all(pool)
    .await?
    .into_iter()
    .collect();
    if !redundant.is_empty() {
        relevant.retain(|m| !redundant.contains(&m.knowledge.memory_id));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn log_recall_event(
    pool: &Pool,
    ctx: RecallContext,
    repository_id: Option<Uuid>,
    collection_id: Option<Uuid>,
    query_text: Option<&str>,
    applicability: &[String],
    mandatory: &[EffectiveMemory],
    relevant: &[EffectiveMemory],
) -> Result<Uuid, sqlx::Error> {
    let event_id = Uuid::new_v4();
    let mut tx = pool.begin().await?;
    // Verify optional session references still exist so stale headers never break recall.
    let pty_id: Option<Uuid> = if let Some(id) = ctx.pty_session_id {
        sqlx::query_scalar("SELECT id FROM pty_sessions WHERE id = $1")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?
    } else {
        None
    };
    let session_uuid: Option<Uuid> = if let Some(id) = ctx.agent_session_uuid {
        sqlx::query_scalar("SELECT session_uuid FROM claude_sessions WHERE session_uuid = $1")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?
    } else {
        None
    };
    sqlx::query(
        "INSERT INTO brain_recall_events
           (id, pty_session_id, agent_session_uuid, repository_id, collection_id, query_text, applicability)
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(event_id)
    .bind(pty_id)
    .bind(session_uuid)
    .bind(repository_id)
    .bind(collection_id)
    .bind(query_text)
    .bind(applicability)
    .execute(&mut *tx)
    .await?;

    for (channel, rows) in [("mandatory", mandatory), ("relevant", relevant)] {
        for row in rows {
            sqlx::query(
                "INSERT INTO brain_recall_event_revisions
                   (recall_event_id, memory_id, revision, channel, score)
                 VALUES ($1, $2, $3, $4, $5)
                 ON CONFLICT DO NOTHING",
            )
            .bind(event_id)
            .bind(row.knowledge.memory_id)
            .bind(row.knowledge.revision)
            .bind(channel)
            .bind(row.score)
            .execute(&mut *tx)
            .await?;
        }
    }
    tx.commit().await?;
    Ok(event_id)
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
