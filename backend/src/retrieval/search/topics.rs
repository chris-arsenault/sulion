use super::*;

#[derive(Debug, Serialize, sqlx::FromRow)]
pub(super) struct SessionMatch {
    agent_session_uuid: Uuid,
    repo: String,
    agent: String,
    archived: bool,
    timestamp: Option<DateTime<Utc>>,
    score: f64,
    topics: Value,
    #[serde(skip)]
    total: i64,
}

pub(super) async fn find(
    state: &RetrievalState,
    filters: &SearchFilters,
    text: &str,
    mode: SearchMode,
    embedding: Option<&[f32]>,
    offset: i64,
    limit: i64,
) -> Result<(Vec<SearchHit>, Option<i64>), RetrievalError> {
    let context = &filters.context;
    let rows = sqlx::query_as::<_, SessionMatch>(
        "WITH matches AS (
            SELECT s.session_uuid, s.repo, s.agent, s.archived, s.latest_event_at,
                   t.first_turn, t.last_turn, t.turn_ids, t.subject,
                   $1::text IS NOT NULL AND (
                     to_tsvector('english', t.subject) @@ plainto_tsquery('english', $1)
                     OR strpos(lower(t.subject), lower($1)) > 0) AS lexical,
                   CASE WHEN t.embedding_model = $3
                        THEN 1 - (t.embedding <=> $2::vector) END AS similarity
              FROM session_topics t JOIN closed_topic_sessions s USING (session_uuid, generation, revision)
              LEFT JOIN agent_session_metadata m USING (session_uuid)
             WHERE EXISTS (SELECT FROM visible_sessions($13) vs WHERE vs.session_uuid=s.session_uuid) AND ($4::text IS NULL OR s.repo = $4)
               AND ($5::uuid IS NULL OR s.session_uuid = $5)
               AND ($6::text IS NULL OR s.agent = $6)
               AND ($7::text IS NULL OR m.model = $7)
               AND ($8::timestamptz IS NULL OR s.latest_event_at >= $8)
               AND ($9::timestamptz IS NULL OR s.latest_event_at <= $9)
        )
        SELECT session_uuid AS agent_session_uuid, repo, agent, archived, latest_event_at AS timestamp,
               max(CASE WHEN lexical THEN 1.0::float8 ELSE similarity END) AS score,
               jsonb_agg(jsonb_build_object('first_turn', first_turn, 'last_turn', last_turn,
                         'turn_ids', turn_ids, 'subject', subject) ORDER BY first_turn) AS topics,
               count(*) OVER () AS total
          FROM matches WHERE lexical OR similarity >= $10
         GROUP BY session_uuid, repo, agent, archived, latest_event_at
         ORDER BY score DESC, latest_event_at DESC NULLS LAST, session_uuid
         LIMIT $11 OFFSET $12"
    )
    .bind((mode != SearchMode::Semantic).then_some(text))
    .bind(embedding.map(vector_literal))
    .bind(&state.config.embedding_model)
    .bind(context.repo.as_deref().filter(|_| context.scope == "repo"))
    .bind(context.agent_session_uuid.filter(|_| context.scope == "session"))
    .bind(&filters.agent).bind(&filters.model).bind(filters.since).bind(filters.until)
    .bind(state.config.semantic_min_score as f64).bind(limit).bind(offset)
    .bind(crate::tenant::current()).fetch_all(&state.pool).await?;
    let end = offset + rows.len() as i64;
    let next = rows.first().filter(|r| r.total > end).map(|_| end);
    Ok((
        rows.into_iter()
            .map(|matched| SearchHit::Topics {
                source_kind: "session_topics",
                matched,
            })
            .collect(),
        next,
    ))
}

pub(super) async fn warn_if_incomplete(
    state: &RetrievalState,
    filters: &SearchFilters,
    mode: SearchMode,
    warnings: &mut Vec<String>,
) -> Result<(), RetrievalError> {
    let context = &filters.context;
    let (missing, pending): (i64, i64) = sqlx::query_as(
        "SELECT count(DISTINCT cs.session_uuid) FILTER (WHERE t.session_uuid IS NULL),
                count(*) FILTER (WHERE t.session_uuid IS NOT NULL AND t.embedding_model IS DISTINCT FROM $1)
           FROM visible_sessions($8) cs
           JOIN pty_sessions p ON p.id = cs.pty_session_id
           JOIN timeline_session_state s USING (session_uuid)
           LEFT JOIN agent_session_metadata m USING (session_uuid)
           LEFT JOIN closed_topic_sessions ready USING (session_uuid)
           LEFT JOIN session_topics t ON (t.session_uuid,t.generation,t.revision)
                                   = (ready.session_uuid,ready.generation,ready.revision)
          WHERE p.state IN ('dead','deleted') AND s.turn_count > 0
            AND ($2::text IS NULL OR p.repo = $2)
            AND ($3::uuid IS NULL OR cs.session_uuid = $3)
            AND ($4::text IS NULL OR cs.agent = $4)
            AND ($5::text IS NULL OR m.model = $5)
            AND ($6::timestamptz IS NULL OR s.latest_event_at >= $6)
            AND ($7::timestamptz IS NULL OR s.latest_event_at <= $7)"
    )
    .bind(&state.config.embedding_model)
    .bind(context.repo.as_deref().filter(|_| context.scope == "repo"))
    .bind(context.agent_session_uuid.filter(|_| context.scope == "session"))
    .bind(&filters.agent).bind(&filters.model).bind(filters.since).bind(filters.until)
    .bind(crate::tenant::current()).fetch_one(&state.pool).await?;
    if missing > 0 {
        warnings.push(format!("{missing} closed sessions in scope have no current topic index. Search transcript text for additional matches."));
    }
    if mode != SearchMode::Lexical && pending > 0 {
        warnings.push(format!(
            "{pending} topic descriptions in scope await semantic indexing."
        ));
    }
    Ok(())
}
