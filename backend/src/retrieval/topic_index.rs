use super::*;

pub(super) async fn index_batch(state: &RetrievalState) -> Result<(), RetrievalError> {
    let model = &state.config.embedding_model;
    let pending: Vec<(Uuid, i32, String)> = sqlx::query_as(
        "SELECT session_uuid, first_turn, subject FROM session_topics
         WHERE embedding_model IS DISTINCT FROM $1 ORDER BY session_uuid, first_turn LIMIT $2",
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
        .map(|(_, _, subject)| subject.clone())
        .collect::<Vec<_>>();
    state.yield_for_live_queries().await;
    let vectors = state.embedding_client().embed_batch(&inputs).await?;
    let mut tx = state.pool.begin().await?;
    for ((session, first_turn, subject), values) in pending.into_iter().zip(vectors) {
        if values.len() != state.config.embedding_dimensions as usize
            || values.iter().any(|v| !v.is_finite())
            || values.iter().all(|v| *v == 0.0)
        {
            return Err(RetrievalError::unavailable("invalid topic embedding"));
        }
        sqlx::query(
            "UPDATE session_topics SET embedding = $4::vector, embedding_model = $5
                     WHERE session_uuid = $1 AND first_turn = $2 AND subject = $3",
        )
        .bind(session)
        .bind(first_turn)
        .bind(subject)
        .bind(vector_literal(&values))
        .bind(model)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(())
}
