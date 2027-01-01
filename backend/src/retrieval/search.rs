use super::*;

mod episodes;
mod evidence;
mod provenance;
mod rrf;
mod semantic;
mod topics;
mod types;

use super::plan_records::{find_plans, PlanMatch, PlanSearch};
pub(super) use episodes::clean_snippet;
pub(crate) use evidence::detect_nonzero_exit_code;
pub(super) use evidence::load_evidence;
use evidence::{
    is_low_value_operation, is_low_value_operation_cmd, non_shell_low_value_tool_names,
};
pub(super) use rrf::{candidate_limit, rrf_contribution};
use rrf::{fuse_transcript_results, is_exact_literal_match};
use semantic::semantic_search;
use types::*;
pub(super) use types::{EpisodeTurn, EvidencePacket, ProvenanceLink, RelatedBranch};

pub(super) async fn search_route(
    State(state): State<Arc<RetrievalState>>,
    headers: HeaderMap,
    Query(query): Query<SearchQuery>,
) -> Result<Json<SearchResponse>, RetrievalError> {
    let response = search_inner(&state, headers, query).await?;
    Ok(Json(response))
}

async fn search_inner(
    state: &RetrievalState,
    headers: HeaderMap,
    query: SearchQuery,
) -> Result<SearchResponse, RetrievalError> {
    let ParsedSearch {
        q,
        search_mode,
        topics_only,
        show_topics,
        offset,
        filters,
    } = parse_search_request(&state.pool, &headers, query).await?;
    let limit = filters.limit;
    let context = filters.context.clone();
    let mut warnings = Vec::new();
    if topics_only {
        topics::warn_if_incomplete(state, &filters, search_mode, &mut warnings).await?;
    }
    let query_vector = query_embedding(state, &q, search_mode, topics_only, &mut warnings).await?;
    let brain_guidance = if !topics_only && should_fetch_brain_guidance(&filters) {
        episodes::fetch_brain_guidance(state, &filters, &q, query_vector.as_deref()).await?
    } else {
        Vec::new()
    };
    let transcript = if topics_only {
        Vec::new()
    } else {
        transcript_hits(state, &filters, &q, search_mode, query_vector.as_deref()).await?
    };
    let plan_matches = search_plan_hits(
        state,
        &q,
        search_mode,
        query_vector.as_deref(),
        &filters,
        &transcript,
    )
    .await?;
    let mut next_offset = None;
    let topic_hits = if show_topics {
        let budget = if topics_only { limit } else { 2.min(limit) };
        let (hits, next) = topics::find(
            state,
            &filters,
            &q,
            search_mode,
            query_vector.as_deref(),
            offset,
            budget,
        )
        .await?;
        if topics_only {
            next_offset = next;
        }
        hits
    } else {
        Vec::new()
    };

    let mut results = if topics_only {
        topic_hits
    } else {
        let (selected_plans, selected_topics, mut selected_transcript) =
            episodes::compose_episode_results(
                &state.pool,
                &filters,
                plan_matches,
                topic_hits,
                transcript,
            )
            .await?;
        load_transcript_evidence(
            &state.pool,
            &mut selected_transcript,
            filters.include_low_value,
            &q,
        )
        .await?;
        let mut combined = Vec::with_capacity(
            selected_plans.len() + selected_topics.len() + selected_transcript.len(),
        );
        combined.extend(selected_plans.into_iter().map(|matched| SearchHit::Plan {
            source_kind: "plan",
            matched: Box::new(matched),
        }));
        combined.extend(selected_topics);
        combined.extend(
            selected_transcript
                .into_iter()
                .map(|result| SearchHit::Transcript(Box::new(result))),
        );
        combined
    };

    if !topics_only && !results.is_empty() {
        provenance::attach_one_hop_links(&state.pool, &filters, &mut results).await?;
    }

    Ok(SearchResponse {
        context,
        search_mode: search_mode.as_str().to_string(),
        warnings,
        brain_guidance,
        results,
        next_offset,
    })
}

fn should_fetch_brain_guidance(filters: &SearchFilters) -> bool {
    !filters.user_only
        && filters.include.iter().any(|kind| kind.covers_digest())
        && filters.file_path.is_none()
        && filters.tool_category.is_none()
        && filters.tool_name.is_none()
        && !filters.errors_only
}

async fn query_embedding(
    state: &RetrievalState,
    text: &str,
    mode: SearchMode,
    topics_only: bool,
    warnings: &mut Vec<String>,
) -> Result<Option<Vec<f32>>, RetrievalError> {
    if mode == SearchMode::Lexical {
        return Ok(None);
    }
    if !topics_only {
        let pending_sources = super::embeddings::pending_source_count(state).await?;
        if pending_sources > 0 {
            warnings.push(format!(
                "{pending_sources} retrieval sources are pending semantic indexing; semantic results may be stale"
            ));
        }
    }
    match state.embed_live_query(text).await {
        Ok(embedding) => Ok(Some(embedding)),
        Err(err) if mode == SearchMode::Hybrid => {
            warnings.push(format!("semantic search skipped: {err}"));
            Ok(None)
        }
        Err(err) => Err(err),
    }
}

async fn transcript_hits(
    state: &RetrievalState,
    filters: &SearchFilters,
    text: &str,
    mode: SearchMode,
    vector: Option<&[f32]>,
) -> Result<Vec<SearchResult>, RetrievalError> {
    let lexical = if mode != SearchMode::Semantic {
        lexical_search(&state.pool, text, filters).await?
    } else {
        Vec::new()
    };
    let semantic = if let Some(embedding) = vector {
        semantic_search(state, text, embedding, filters).await?
    } else {
        Vec::new()
    };
    Ok(fuse_transcript_results(
        lexical,
        semantic,
        mode != SearchMode::Semantic,
    ))
}

async fn search_plan_hits(
    state: &RetrievalState,
    text: &str,
    mode: SearchMode,
    query_vector: Option<&[f32]>,
    filters: &SearchFilters,
    transcript: &[SearchResult],
) -> Result<Vec<PlanMatch>, RetrievalError> {
    if filters.user_only
        || !filters.include.iter().any(|kind| kind.covers_digest())
        || filters.file_path.is_some()
        || filters.tool_category.is_some()
        || filters.tool_name.is_some()
        || filters.errors_only
    {
        return Ok(Vec::new());
    }
    let context = &filters.context;
    find_plans(
        &state.pool,
        PlanSearch {
            text,
            query_vector,
            embedding_model: &state.config.embedding_model,
            semantic_min_score: state.config.semantic_min_score,
            repo: context.repo.as_deref().filter(|_| context.scope == "repo"),
            session: context
                .agent_session_uuid
                .filter(|_| context.scope == "session"),
            since: filters.since,
            until: filters.until,
            matching_turns: transcript
                .iter()
                .filter(|result| result.tool.is_none())
                .filter_map(|result| {
                    Some((result.agent_session_uuid, result.turn_id?, result.score))
                })
                .collect(),
            limit: filters.limit,
            lexical: mode != SearchMode::Semantic,
            agent: filters.agent.as_deref(),
            model: filters.model.as_deref(),
        },
    )
    .await
}

async fn lexical_search(
    pool: &Pool,
    q: &str,
    filters: &SearchFilters,
) -> Result<Vec<SearchResult>, RetrievalError> {
    let include = filters
        .include
        .iter()
        .map(|kind| kind.as_str().to_string())
        .collect::<Vec<_>>();
    let mut results = Vec::new();
    let rows = sqlx::query(
        "WITH candidates AS ( \
             SELECT \
                CASE \
                  WHEN e.speaker = 'assistant' AND b.kind = 'text' THEN 'assistant_text' \
                  WHEN e.speaker = 'user' AND b.kind = 'text' THEN 'user_prompt' \
                  WHEN e.speaker = 'summary' AND b.kind = 'text' THEN 'summary' \
                  ELSE NULL \
                END AS source_kind, \
                e.session_uuid, e.byte_offset, b.ord AS block_ord, e.timestamp, \
                cs.agent, cs.pty_session_id, ps.repo AS pty_repo, asm.cwd, asm.model, \
                b.text, \
                (similarity(b.text, $1) + \
                 CASE WHEN octet_length(b.text) <= 1000000 \
                      THEN COALESCE(ts_rank_cd(to_tsvector('simple', b.text), plainto_tsquery('simple', $1)), 0) \
                      ELSE 0 \
                 END)::REAL AS lexical_score, \
                tt.turn_id, tt.preview AS turn_preview \
             FROM event_blocks b \
             JOIN events e ON e.session_uuid = b.session_uuid AND e.byte_offset = b.byte_offset \
             JOIN visible_sessions($14) cs ON cs.session_uuid = e.session_uuid \
             LEFT JOIN pty_sessions ps ON ps.id = cs.pty_session_id \
             LEFT JOIN agent_session_metadata asm ON asm.session_uuid = cs.session_uuid \
             LEFT JOIN LATERAL ( \
                SELECT turn_id, preview \
                  FROM timeline_turns tt \
                 WHERE tt.session_uuid = e.session_uuid \
                   AND tt.start_timestamp <= e.timestamp \
                   AND tt.end_timestamp >= e.timestamp \
                 ORDER BY tt.duration_ms ASC, tt.turn_id ASC \
                 LIMIT 1 \
             ) tt ON TRUE \
             WHERE b.kind = 'text' \
               AND b.text IS NOT NULL \
               AND b.text ILIKE '%' || $1 || '%' \
               AND ($2::UUID IS NULL OR e.session_uuid = $2) \
               AND ($3::TEXT IS NULL OR COALESCE(ps.repo, CASE WHEN asm.cwd LIKE '/home/sulion/repos/%' THEN split_part(substr(asm.cwd, length('/home/sulion/repos/') + 1), '/', 1) WHEN asm.cwd LIKE '/home/sulion/workspaces/%' THEN split_part(substr(asm.cwd, length('/home/sulion/workspaces/') + 1), '/', 1) ELSE NULL END) = $3) \
               AND ($4::TEXT IS NULL OR cs.agent = $4) \
               AND ($5::TEXT IS NULL OR asm.model = $5) \
               AND ($6::TIMESTAMPTZ IS NULL OR e.timestamp >= $6) \
               AND ($7::TIMESTAMPTZ IS NULL OR e.timestamp <= $7) \
        ) \
        SELECT * \
          FROM candidates c \
         WHERE source_kind = ANY($8) \
           AND ($9::BOOLEAN = FALSE OR EXISTS ( \
                SELECT 1 FROM timeline_operations o \
                 WHERE o.session_uuid = c.session_uuid \
                   AND o.turn_id = c.turn_id \
                   AND (o.is_error OR o.result_is_error) \
           )) \
           AND ($10::TEXT IS NULL OR EXISTS ( \
                SELECT 1 FROM timeline_file_touches ft \
                 WHERE ft.session_uuid = c.session_uuid \
                   AND ft.turn_id = c.turn_id \
                   AND ft.repo_rel_path = $10 \
           )) \
           AND ($11::TEXT IS NULL OR EXISTS ( \
                SELECT 1 FROM timeline_operations o \
                 WHERE o.session_uuid = c.session_uuid \
                   AND o.turn_id = c.turn_id \
                   AND o.operation_category = $11 \
           )) \
           AND ($12::TEXT IS NULL OR EXISTS ( \
                SELECT 1 FROM timeline_operations o \
                 WHERE o.session_uuid = c.session_uuid \
                   AND o.turn_id = c.turn_id \
                   AND o.name = $12 \
           )) \
         ORDER BY lexical_score DESC, timestamp DESC \
         LIMIT $13",
    )
    .bind(q)
    .bind(if filters.context.scope == "session" {
        filters.context.agent_session_uuid
    } else {
        None
    })
    .bind(if filters.context.scope == "repo" {
        filters.context.repo.as_deref()
    } else {
        None
    })
    .bind(filters.agent.as_deref())
    .bind(filters.model.as_deref())
    .bind(filters.since)
    .bind(filters.until)
    .bind(&include)
    .bind(filters.errors_only)
    .bind(filters.file_path.as_deref())
    .bind(filters.tool_category.as_deref())
    .bind(filters.tool_name.as_deref())
    .bind(candidate_limit(filters.limit))
    .bind(crate::tenant::current()).fetch_all(pool)
    .await?;

    results.extend(
        rows.into_iter()
            .filter_map(|row| row_to_search_result(row, Some("lexical"), q)),
    );

    if filters.include.iter().any(|kind| kind.is_tool()) {
        results.extend(lexical_tool_search(pool, q, filters).await?);
    }

    if filters.include.iter().any(|kind| kind.covers_digest()) {
        results.extend(lexical_digest_search(pool, q, filters).await?);
    }

    Ok(results)
}

/// Lexical search over archived sessions. A purged session keeps only its
/// turn digest, so the hit is the turn: full-text over the markdown (the
/// prompt, assistant text, and tool headers) plus the prompt itself.
async fn lexical_digest_search(
    pool: &Pool,
    q: &str,
    filters: &SearchFilters,
) -> Result<Vec<SearchResult>, RetrievalError> {
    let rows = sqlx::query(
        "SELECT CASE WHEN $11 THEN 'user_prompt' ELSE 'turn_digest' END AS source_kind, \
                tt.session_uuid, NULL::BIGINT AS byte_offset, NULL::INT AS block_ord, \
                tt.end_timestamp AS timestamp, \
                cs.agent, cs.pty_session_id, ps.repo AS pty_repo, asm.cwd, asm.model, \
                document.text, \
                (COALESCE(ts_rank_cd(to_tsvector('simple', document.text), plainto_tsquery('simple', $1)), 0) \
                 + CASE WHEN tt.user_prompt_text ILIKE '%' || $1 || '%' THEN 0.5 ELSE 0 END)::REAL AS lexical_score, \
                tt.turn_id, tt.preview AS turn_preview, TRUE AS archived \
           FROM timeline_turns tt \
           JOIN visible_sessions($12) cs ON cs.session_uuid = tt.session_uuid \
           LEFT JOIN pty_sessions ps ON ps.id = cs.pty_session_id \
           LEFT JOIN agent_session_metadata asm ON asm.session_uuid = cs.session_uuid \
          CROSS JOIN LATERAL (SELECT CASE WHEN $11::boolean THEN tt.user_prompt_text ELSE tt.markdown END AS text) document \
          WHERE cs.purged_at IS NOT NULL \
            AND octet_length(document.text) <= 1000000 \
            AND (to_tsvector('simple', document.text) @@ plainto_tsquery('simple', $1) \
                 OR tt.user_prompt_text ILIKE '%' || $1 || '%') \
            AND ($2::UUID IS NULL OR tt.session_uuid = $2) \
            AND ($3::TEXT IS NULL OR COALESCE(ps.repo, CASE WHEN asm.cwd LIKE '/home/sulion/repos/%' THEN split_part(substr(asm.cwd, length('/home/sulion/repos/') + 1), '/', 1) WHEN asm.cwd LIKE '/home/sulion/workspaces/%' THEN split_part(substr(asm.cwd, length('/home/sulion/workspaces/') + 1), '/', 1) ELSE NULL END) = $3) \
            AND ($4::TEXT IS NULL OR cs.agent = $4) \
            AND ($5::TEXT IS NULL OR asm.model = $5) \
            AND ($6::TIMESTAMPTZ IS NULL OR tt.end_timestamp >= $6) \
            AND ($7::TIMESTAMPTZ IS NULL OR tt.end_timestamp <= $7) \
            AND ($8::BOOLEAN = FALSE OR tt.has_errors) \
            AND ($9::TEXT IS NULL OR tt.files_json @> jsonb_build_array(jsonb_build_object('path', $9::TEXT))) \
          ORDER BY lexical_score DESC, tt.end_timestamp DESC \
          LIMIT $10",
    )
    .bind(q)
    .bind(if filters.context.scope == "session" {
        filters.context.agent_session_uuid
    } else {
        None
    })
    .bind(if filters.context.scope == "repo" {
        filters.context.repo.as_deref()
    } else {
        None
    })
    .bind(filters.agent.as_deref())
    .bind(filters.model.as_deref())
    .bind(filters.since)
    .bind(filters.until)
    .bind(filters.errors_only)
    .bind(filters.file_path.as_deref())
    .bind(candidate_limit(filters.limit))
    .bind(filters.user_only)
    .bind(crate::tenant::current()).fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|row| row_to_search_result(row, Some("lexical"), q))
        .collect())
}

const LEXICAL_TOOL_CANDIDATES_SQL: &str = "WITH tool_sources AS ( \
     SELECT \
        'tool_call' AS source_kind, \
        o.session_uuid, o.turn_id, o.operation_ord, tt.end_timestamp AS timestamp, \
        cs.agent, ps.repo AS pty_repo, asm.cwd, asm.model, \
        concat_ws(' ', o.name, o.raw_name, o.operation_type, o.operation_category, o.input::TEXT) AS text, \
        o.name, o.raw_name, o.operation_type, o.operation_category, \
        COALESCE(o.input->>'cmd', o.input->>'command') AS cmd, \
        o.is_error, o.result_is_error \
     FROM timeline_operations o \
     JOIN timeline_turns tt ON tt.session_uuid = o.session_uuid AND tt.turn_id = o.turn_id \
     JOIN visible_sessions($16) cs ON cs.session_uuid = o.session_uuid \
     LEFT JOIN pty_sessions ps ON ps.id = cs.pty_session_id \
     LEFT JOIN agent_session_metadata asm ON asm.session_uuid = cs.session_uuid \
     WHERE o.input IS NOT NULL \
     UNION ALL \
     SELECT \
        CASE WHEN o.result_is_error OR o.is_error THEN 'tool_error' ELSE 'tool_result' END AS source_kind, \
        o.session_uuid, o.turn_id, o.operation_ord, tt.end_timestamp AS timestamp, \
        cs.agent, ps.repo AS pty_repo, asm.cwd, asm.model, \
        concat_ws(' ', o.name, o.result_content, o.result_payload::TEXT) AS text, \
        o.name, o.raw_name, o.operation_type, o.operation_category, \
        COALESCE(o.input->>'cmd', o.input->>'command') AS cmd, \
        o.is_error, o.result_is_error \
     FROM timeline_operations o \
     JOIN timeline_turns tt ON tt.session_uuid = o.session_uuid AND tt.turn_id = o.turn_id \
     JOIN visible_sessions($16) cs ON cs.session_uuid = o.session_uuid \
     LEFT JOIN pty_sessions ps ON ps.id = cs.pty_session_id \
     LEFT JOIN agent_session_metadata asm ON asm.session_uuid = cs.session_uuid \
     WHERE o.result_content IS NOT NULL OR o.result_payload IS NOT NULL OR o.result_is_error OR o.is_error \
), candidates AS ( \
     SELECT source_kind, session_uuid, turn_id, operation_ord, timestamp, \
            name, raw_name, operation_type, cmd, \
            (similarity(text, $1) + \
             CASE WHEN octet_length(text) <= 1000000 \
                  THEN COALESCE(ts_rank_cd(to_tsvector('simple', text), plainto_tsquery('simple', $1)), 0) \
                  ELSE 0 \
             END)::REAL AS lexical_score \
       FROM tool_sources \
      WHERE length(trim(text)) > 0 \
        AND text ILIKE '%' || $1 || '%' \
        AND source_kind = ANY($2) \
        AND ($3::UUID IS NULL OR session_uuid = $3) \
        AND ($4::TEXT IS NULL OR COALESCE(pty_repo, CASE WHEN cwd LIKE '/home/sulion/repos/%' THEN split_part(substr(cwd, length('/home/sulion/repos/') + 1), '/', 1) WHEN cwd LIKE '/home/sulion/workspaces/%' THEN split_part(substr(cwd, length('/home/sulion/workspaces/') + 1), '/', 1) ELSE NULL END) = $4) \
        AND ($5::TEXT IS NULL OR agent = $5) \
        AND ($6::TEXT IS NULL OR model = $6) \
        AND ($7::TIMESTAMPTZ IS NULL OR timestamp >= $7) \
        AND ($8::TIMESTAMPTZ IS NULL OR timestamp <= $8) \
        AND ($9::BOOLEAN = FALSE OR is_error OR result_is_error) \
        AND ($10::TEXT IS NULL OR EXISTS ( \
             SELECT 1 FROM timeline_file_touches ft \
              WHERE ft.session_uuid = tool_sources.session_uuid \
                AND ft.turn_id = tool_sources.turn_id \
                AND ft.repo_rel_path = $10 \
        )) \
        AND ($11::TEXT IS NULL OR operation_category = $11) \
        AND ($12::TEXT IS NULL OR name = $12) \
        AND ($14::BOOLEAN OR NOT ( \
             lower(COALESCE(name, '')) = ANY($15::TEXT[]) \
             OR lower(COALESCE(raw_name, '')) = ANY($15::TEXT[]) \
             OR lower(COALESCE(operation_type, '')) = ANY($15::TEXT[]) \
        )) \
) \
SELECT source_kind, session_uuid, turn_id, operation_ord, name, raw_name, \
       operation_type, cmd, lexical_score, timestamp \
  FROM candidates \
 ORDER BY lexical_score DESC, timestamp DESC \
 LIMIT $13";

const LEXICAL_TOOL_HYDRATE_SQL: &str = "SELECT k.source_kind, k.lexical_score, \
       o.session_uuid, o.turn_id, o.operation_ord, tt.end_timestamp AS timestamp, \
       cs.agent, cs.pty_session_id, ps.repo AS pty_repo, asm.cwd, asm.model, \
       CASE \
         WHEN k.source_kind = 'tool_call' \
           THEN concat_ws(' ', o.name, o.raw_name, o.operation_type, o.operation_category, o.input::TEXT) \
         ELSE concat_ws(' ', o.name, o.result_content, o.result_payload::TEXT) \
       END AS text, \
       o.name, o.raw_name, o.operation_type, o.operation_category, o.input, \
       o.result_content, o.result_payload, o.is_error, o.result_is_error, \
       tt.preview AS turn_preview \
  FROM unnest($1::UUID[], $2::BIGINT[], $3::INT[], $4::TEXT[], $5::REAL[]) \
       WITH ORDINALITY AS k(session_uuid, turn_id, operation_ord, source_kind, lexical_score, rank_ord) \
  JOIN timeline_operations o \
    ON o.session_uuid = k.session_uuid AND o.turn_id = k.turn_id AND o.operation_ord = k.operation_ord \
  JOIN timeline_turns tt ON tt.session_uuid = o.session_uuid AND tt.turn_id = o.turn_id \
  JOIN visible_sessions($6) cs ON cs.session_uuid = o.session_uuid \
  LEFT JOIN pty_sessions ps ON ps.id = cs.pty_session_id \
  LEFT JOIN agent_session_metadata asm ON asm.session_uuid = cs.session_uuid \
 ORDER BY k.rank_ord ASC";

async fn lexical_tool_search(
    pool: &Pool,
    q: &str,
    filters: &SearchFilters,
) -> Result<Vec<SearchResult>, RetrievalError> {
    let low_value_tool_names = non_shell_low_value_tool_names();
    let pool_limit = candidate_limit(filters.limit);
    let sql_limit: Option<i64> = filters.include_low_value.then_some(pool_limit);
    let include = filters
        .include
        .iter()
        .filter(|kind| kind.is_tool())
        .map(|kind| kind.as_str().to_string())
        .collect::<Vec<_>>();
    if include.is_empty() {
        return Ok(Vec::new());
    }
    let candidates = sqlx::query(LEXICAL_TOOL_CANDIDATES_SQL)
        .bind(q)
        .bind(&include)
        .bind(if filters.context.scope == "session" {
            filters.context.agent_session_uuid
        } else {
            None
        })
        .bind(if filters.context.scope == "repo" {
            filters.context.repo.as_deref()
        } else {
            None
        })
        .bind(filters.agent.as_deref())
        .bind(filters.model.as_deref())
        .bind(filters.since)
        .bind(filters.until)
        .bind(filters.errors_only)
        .bind(filters.file_path.as_deref())
        .bind(filters.tool_category.as_deref())
        .bind(filters.tool_name.as_deref())
        .bind(sql_limit)
        .bind(filters.include_low_value)
        .bind(&low_value_tool_names)
        .bind(crate::tenant::current())
        .fetch_all(pool)
        .await?;

    let mut sessions = Vec::new();
    let mut turns = Vec::new();
    let mut ords = Vec::new();
    let mut kinds = Vec::new();
    let mut scores = Vec::new();
    for row in candidates {
        if !filters.include_low_value {
            let name: Option<String> = row.try_get("name").ok().flatten();
            let raw_name: Option<String> = row.try_get("raw_name").ok().flatten();
            let op_type: Option<String> = row.try_get("operation_type").ok().flatten();
            let cmd: Option<String> = row.try_get("cmd").ok().flatten();
            if is_low_value_operation_cmd(
                name.as_deref(),
                raw_name.as_deref(),
                op_type.as_deref(),
                cmd.as_deref(),
            ) {
                continue;
            }
        }
        sessions.push(row.get::<Uuid, _>("session_uuid"));
        turns.push(row.get::<i64, _>("turn_id"));
        ords.push(row.get::<i32, _>("operation_ord"));
        kinds.push(row.get::<String, _>("source_kind"));
        scores.push(row.get::<f32, _>("lexical_score"));
        if sessions.len() >= pool_limit.max(0) as usize {
            break;
        }
    }
    if sessions.is_empty() {
        return Ok(Vec::new());
    }

    let rows = sqlx::query(LEXICAL_TOOL_HYDRATE_SQL)
        .bind(&sessions)
        .bind(&turns)
        .bind(&ords)
        .bind(&kinds)
        .bind(&scores)
        .bind(crate::tenant::current())
        .fetch_all(pool)
        .await?;
    Ok(rows
        .into_iter()
        .filter_map(|row| row_to_tool_search_result(row, Some("lexical"), q))
        .collect())
}

fn row_to_search_result(
    row: sqlx::postgres::PgRow,
    source: Option<&str>,
    query_text: &str,
) -> Option<SearchResult> {
    let source_kind: Option<String> = row.try_get("source_kind").ok()?;
    let source_kind = source_kind?;
    let lexical_score = match source {
        Some("lexical") => row.try_get::<f32, _>("lexical_score").ok(),
        _ => None,
    };
    let semantic_score = match source {
        Some("semantic") => row.try_get::<f32, _>("semantic_score").ok(),
        _ => None,
    };
    let text: String = row.try_get("text").unwrap_or_default();
    let exact_match = is_exact_literal_match(query_text, &text);
    let snippet = snippet(&text);
    let preview: Option<String> = row.try_get("turn_preview").ok();
    let repo = row
        .try_get::<Option<String>, _>("pty_repo")
        .unwrap_or_default()
        .or_else(|| {
            row.try_get::<Option<String>, _>("cwd")
                .unwrap_or_default()
                .as_deref()
                .and_then(infer_repo_from_cwd)
        });
    Some(SearchResult {
        source_kind,
        score: lexical_score.or(semantic_score).unwrap_or(0.0),
        lexical_score,
        semantic_score,
        repo,
        agent_session_uuid: row.try_get("session_uuid").ok()?,
        agent: row.try_get("agent").ok()?,
        pty_session_id: row.try_get("pty_session_id").ok().flatten(),
        turn_id: row.try_get("turn_id").ok().flatten(),
        operation_ord: row.try_get("operation_ord").ok().flatten(),
        byte_offset: row.try_get("byte_offset").ok(),
        block_ord: row.try_get("block_ord").ok(),
        timestamp: row.try_get("timestamp").ok(),
        preview: preview.unwrap_or_else(|| snippet.clone()),
        snippet,
        tool: None,
        evidence: None,
        archived: row.try_get("archived").unwrap_or(false),
        episode_turns: Vec::new(),
        related_links: Vec::new(),
        exact_match,
    })
}

fn row_to_any_search_result(
    row: sqlx::postgres::PgRow,
    source: Option<&str>,
    query_text: &str,
) -> Option<SearchResult> {
    let source_kind: Option<String> = row.try_get("source_kind").ok()?;
    match source_kind.as_deref()? {
        "tool_call" | "tool_result" | "tool_error" => {
            row_to_tool_search_result(row, source, query_text)
        }
        _ => row_to_search_result(row, source, query_text),
    }
}

fn row_to_tool_search_result(
    row: sqlx::postgres::PgRow,
    source: Option<&str>,
    query_text: &str,
) -> Option<SearchResult> {
    let source_kind: String = row.try_get("source_kind").ok()?;
    let lexical_score = match source {
        Some("lexical") => row.try_get::<f32, _>("lexical_score").ok(),
        _ => None,
    };
    let semantic_score = match source {
        Some("semantic") => row.try_get::<f32, _>("semantic_score").ok(),
        _ => None,
    };
    let text: String = row.try_get("text").unwrap_or_default();
    let exact_match = is_exact_literal_match(query_text, &text);
    let snippet = snippet(&text);
    let preview: Option<String> = row.try_get("turn_preview").ok();
    let repo = row
        .try_get::<Option<String>, _>("pty_repo")
        .unwrap_or_default()
        .or_else(|| {
            row.try_get::<Option<String>, _>("cwd")
                .unwrap_or_default()
                .as_deref()
                .and_then(infer_repo_from_cwd)
        });
    Some(SearchResult {
        source_kind,
        score: lexical_score.or(semantic_score).unwrap_or(0.0),
        lexical_score,
        semantic_score,
        repo,
        agent_session_uuid: row.try_get("session_uuid").ok()?,
        agent: row.try_get("agent").ok()?,
        pty_session_id: row.try_get("pty_session_id").ok().flatten(),
        turn_id: row.try_get("turn_id").ok().flatten(),
        operation_ord: row.try_get("operation_ord").ok().flatten(),
        byte_offset: None,
        block_ord: None,
        timestamp: row.try_get("timestamp").ok(),
        preview: preview.unwrap_or_else(|| snippet.clone()),
        snippet,
        tool: Some(ToolSearchPayload {
            name: row.try_get("name").unwrap_or_default(),
            raw_name: row.try_get("raw_name").ok().flatten(),
            operation_type: row.try_get("operation_type").ok().flatten(),
            operation_category: row.try_get("operation_category").ok().flatten(),
            input: row.try_get("input").ok().flatten(),
            result_content: row.try_get("result_content").ok().flatten(),
            result_payload: row.try_get("result_payload").ok().flatten(),
            is_error: row.try_get::<bool, _>("is_error").unwrap_or(false)
                || row.try_get::<bool, _>("result_is_error").unwrap_or(false),
        }),
        evidence: None,
        archived: row.try_get("archived").unwrap_or(false),
        episode_turns: Vec::new(),
        related_links: Vec::new(),
        exact_match,
    })
}

pub(super) fn snippet(text: &str) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    const MAX: usize = 320;
    if text.chars().count() <= MAX {
        return text;
    }
    let mut out = text.chars().take(MAX).collect::<String>();
    out.push_str("...");
    out
}

async fn load_transcript_evidence(
    pool: &Pool,
    results: &mut [SearchResult],
    include_low_value: bool,
    query: &str,
) -> Result<(), RetrievalError> {
    for result in results {
        if let Some(turn_id) = result.turn_id {
            result.evidence = load_evidence(
                pool,
                result.agent_session_uuid,
                turn_id,
                include_low_value,
                Some(4),
                Some(query),
                result.operation_ord,
            )
            .await?;
        }
    }
    Ok(())
}
