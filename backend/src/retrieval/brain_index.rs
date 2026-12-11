use super::*;

#[derive(sqlx::FromRow)]
struct PendingRevision {
    memory_id: Uuid,
    revision: i64,
    title: String,
    body: String,
}

pub(super) async fn index_revisions(state: &RetrievalState) -> Result<(), RetrievalError> {
    let model = &state.config.embedding_model;
    let pending = sqlx::query_as::<_, PendingRevision>(
        "SELECT r.memory_id, r.revision, r.title, r.body
         FROM brain_memories m JOIN brain_revisions r
              ON (r.memory_id, r.revision) = (m.id, m.head_revision)
         WHERE NOT EXISTS (SELECT 1 FROM brain_embeddings e
            WHERE (e.memory_id, e.revision, e.model) = (r.memory_id, r.revision, $1))
         ORDER BY r.recorded_at, r.memory_id LIMIT $2",
    )
    .bind(model)
    .bind(state.config.embedding_batch_size as i64)
    .fetch_all(&state.pool)
    .await?;
    if pending.is_empty() {
        return Ok(());
    }

    let inputs = pending
        .iter()
        .map(|row| {
            row.title
                .chars()
                .chain(std::iter::once('\n'))
                .chain(row.body.chars())
                .take(state.config.embedding_max_chars)
                .collect::<String>()
        })
        .collect::<Vec<_>>();
    let embeddings = state.embedding_client().embed_batch(&inputs).await?;
    let mut tx = state.pool.begin().await?;
    for (row, embedding) in pending.iter().zip(embeddings) {
        let vector = checked_vector(state, &embedding)?;
        sqlx::query(
            "INSERT INTO brain_embeddings (memory_id, revision, model, embedding)
             SELECT memory_id, revision, $3, $4::vector FROM brain_revisions
             WHERE (memory_id, revision) = ($1, $2) ON CONFLICT DO NOTHING",
        )
        .bind(row.memory_id)
        .bind(row.revision)
        .bind(model)
        .bind(vector)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

pub(super) async fn semantic_search(
    State(state): State<Arc<RetrievalState>>,
    Query(query): Query<crate::brain::SearchQuery>,
) -> Result<Json<Vec<crate::brain::Revision>>, RetrievalError> {
    let text = query
        .q
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .ok_or_else(|| RetrievalError::bad_request("q is required"))?;
    let embedding = state.embedding_client().embed_one(text).await?;
    let vector = checked_vector(&state, &embedding)?;
    let semantic = (
        vector.as_str(),
        state.config.embedding_model.as_str(),
        state.config.semantic_min_score,
    );
    Ok(Json(
        crate::brain::search(&state.pool, query, Some(semantic)).await?,
    ))
}

fn checked_vector(state: &RetrievalState, values: &[f32]) -> Result<String, RetrievalError> {
    if values.len() != state.config.embedding_dimensions as usize
        || values.iter().any(|value| !value.is_finite())
        || values.iter().all(|value| *value == 0.0)
    {
        return Err(RetrievalError::unavailable(
            "invalid Brain embedding vector",
        ));
    }
    Ok(vector_literal(values))
}
