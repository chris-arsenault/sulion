use super::*;

mod semantic;
mod topics;
mod types;

use super::plan_records::{find_plans, PlanSearch};
use semantic::semantic_search;
pub(super) use types::EvidencePacket;
use types::*;

const LOW_VALUE_TOOL_NAMES: &[&str] = &[
    "exec_command",
    "bash",
    "write_stdin",
    "apply_patch",
    "edit",
    "write",
    "read",
    "glob",
    "grep",
    "view_image",
];

fn low_value_tool_names() -> Vec<String> {
    LOW_VALUE_TOOL_NAMES
        .iter()
        .map(|name| (*name).to_string())
        .collect()
}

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
    let q = query.q.trim().to_string();
    if q.is_empty() {
        return Err(RetrievalError::bad_request("q must not be empty"));
    }
    let scope = Scope::parse(query.scope.as_deref())?;
    let search_mode = SearchMode::parse(query.search_mode.as_deref())?;
    let tool_category = clean_opt(query.tool_category);
    let tool_name = clean_opt(query.tool_name);
    let include_raw = query.include.as_deref().or_else(|| {
        if tool_category.is_some() || tool_name.is_some() {
            Some("tools")
        } else {
            None
        }
    });
    let user_only = include_raw == Some("user-only");
    let topics_only = include_raw == Some("topics");
    let include = match include_raw {
        Some("topics") => HashSet::new(),
        Some("user-only") => parse_includes(Some("user"))?,
        _ => parse_includes(include_raw)?,
    };
    let limit = query.limit.unwrap_or(20).clamp(1, MAX_SEARCH_LIMIT);
    let context_query = ContextQuery {
        repo: query.repo.clone(),
        scope: query.scope.clone(),
        agent_session_uuid: query.agent_session_uuid,
        pty_session_id: query.pty_session_id,
        workspace_id: query.workspace_id,
        cwd: query.cwd.clone(),
    };
    let context = resolve_context(&state.pool, &headers, context_query, scope).await?;

    let filters = SearchFilters {
        user_only,
        context: context.clone(),
        include,
        file_path: clean_opt(query.file_path),
        tool_category,
        tool_name,
        include_low_value: query.include_low_value.unwrap_or(false),
        agent: clean_opt(query.agent),
        model: clean_opt(query.model),
        errors_only: query.errors_only.unwrap_or(false),
        since: query.since,
        until: query.until,
        limit,
    };

    let show_topics = (topics_only || include_raw.is_none())
        && filters.file_path.is_none()
        && filters.tool_category.is_none()
        && filters.tool_name.is_none()
        && !filters.errors_only;
    if topics_only && !show_topics {
        return Err(RetrievalError::bad_request(
            "topic search cannot filter tool evidence",
        ));
    }
    if !topics_only && query.offset.is_some() {
        return Err(RetrievalError::bad_request("offset requires topic search"));
    }
    let mut warnings = Vec::new();
    if topics_only {
        topics::warn_if_incomplete(state, &filters, search_mode, &mut warnings).await?;
    }
    let query_vector = query_embedding(state, &q, search_mode, topics_only, &mut warnings).await?;
    let mut transcript = if topics_only {
        Vec::new()
    } else {
        transcript_hits(state, &filters, &q, search_mode, query_vector.as_deref()).await?
    };
    let mut results = search_plan_hits(&state.pool, &q, search_mode, &filters, &transcript).await?;
    let mut next_offset = None;
    if show_topics && results.len() < limit as usize {
        let budget = if topics_only {
            limit
        } else {
            (limit - results.len() as i64).min(3)
        };
        let (hits, next) = topics::find(
            state,
            &filters,
            &q,
            search_mode,
            query_vector.as_deref(),
            query.offset.unwrap_or(0).max(0),
            budget,
        )
        .await?;
        if topics_only {
            next_offset = next;
        }
        results.extend(hits);
    }
    let transcript_limit = limit - results.len() as i64;
    finalize_results(
        &state.pool,
        &mut transcript,
        transcript_limit,
        filters.include_low_value,
    )
    .await?;
    results.extend(
        transcript
            .into_iter()
            .map(|result| SearchHit::Transcript(Box::new(result))),
    );
    Ok(SearchResponse {
        context,
        search_mode: search_mode.as_str().to_string(),
        warnings,
        results,
        next_offset,
    })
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
    match state.embedding_client().embed_one(text).await {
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
    let mut merged = HashMap::new();
    if mode != SearchMode::Semantic {
        for result in lexical_search(&state.pool, text, filters).await? {
            merged.insert(ResultKey::from_result(&result), result);
        }
    }
    if let Some(embedding) = vector {
        for result in semantic_search(state, embedding, filters).await? {
            let key = ResultKey::from_result(&result);
            if let Some(existing) = merged.get_mut(&key) {
                existing.semantic_score = result.semantic_score;
                existing.score = combined_score(existing.lexical_score, existing.semantic_score);
            } else {
                merged.insert(key, result);
            }
        }
    }
    Ok(merged.into_values().collect())
}

async fn search_plan_hits(
    pool: &Pool,
    text: &str,
    mode: SearchMode,
    filters: &SearchFilters,
    transcript: &[SearchResult],
) -> Result<Vec<SearchHit>, RetrievalError> {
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
    let matches = find_plans(
        pool,
        PlanSearch {
            text,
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
    .await?;
    Ok(matches
        .into_iter()
        .map(|matched| SearchHit::Plan {
            source_kind: "plan",
            matched: Box::new(matched),
        })
        .collect())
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
    .bind(filters.limit)
    .bind(crate::tenant::current()).fetch_all(pool)
    .await?;

    results.extend(
        rows.into_iter()
            .filter_map(|row| row_to_search_result(row, Some("lexical"))),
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
    .bind(filters.limit)
    .bind(filters.user_only)
    .bind(crate::tenant::current()).fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|row| row_to_search_result(row, Some("lexical")))
        .collect())
}

async fn lexical_tool_search(
    pool: &Pool,
    q: &str,
    filters: &SearchFilters,
) -> Result<Vec<SearchResult>, RetrievalError> {
    let low_value_tool_names = low_value_tool_names();
    let include = filters
        .include
        .iter()
        .filter(|kind| kind.is_tool())
        .map(|kind| kind.as_str().to_string())
        .collect::<Vec<_>>();
    if include.is_empty() {
        return Ok(Vec::new());
    }
    let rows = sqlx::query(
        "WITH tool_sources AS ( \
             SELECT \
                'tool_call' AS source_kind, \
                o.session_uuid, o.turn_id, o.operation_ord, tt.end_timestamp AS timestamp, \
                cs.agent, cs.pty_session_id, ps.repo AS pty_repo, asm.cwd, asm.model, \
                concat_ws(' ', o.name, o.raw_name, o.operation_type, o.operation_category, o.input::TEXT) AS text, \
                o.name, o.raw_name, o.operation_type, o.operation_category, o.input, \
                o.result_content, o.result_payload, o.is_error, o.result_is_error, tt.preview AS turn_preview \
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
                cs.agent, cs.pty_session_id, ps.repo AS pty_repo, asm.cwd, asm.model, \
                concat_ws(' ', o.name, o.result_content, o.result_payload::TEXT) AS text, \
                o.name, o.raw_name, o.operation_type, o.operation_category, o.input, \
                o.result_content, o.result_payload, o.is_error, o.result_is_error, tt.preview AS turn_preview \
             FROM timeline_operations o \
             JOIN timeline_turns tt ON tt.session_uuid = o.session_uuid AND tt.turn_id = o.turn_id \
             JOIN visible_sessions($16) cs ON cs.session_uuid = o.session_uuid \
             LEFT JOIN pty_sessions ps ON ps.id = cs.pty_session_id \
             LEFT JOIN agent_session_metadata asm ON asm.session_uuid = cs.session_uuid \
             WHERE o.result_content IS NOT NULL OR o.result_payload IS NOT NULL OR o.result_is_error OR o.is_error \
        ), candidates AS ( \
             SELECT *, \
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
        SELECT * FROM candidates \
         ORDER BY lexical_score DESC, timestamp DESC \
         LIMIT $13",
    )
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
    .bind(filters.limit)
    .bind(filters.include_low_value)
    .bind(&low_value_tool_names)
    .bind(crate::tenant::current()).fetch_all(pool)
    .await?;

    Ok(rows
        .into_iter()
        .filter_map(|row| row_to_tool_search_result(row, Some("lexical")))
        .collect())
}

fn row_to_search_result(row: sqlx::postgres::PgRow, source: Option<&str>) -> Option<SearchResult> {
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
        score: combined_score(lexical_score, semantic_score),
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
    })
}

fn row_to_any_search_result(
    row: sqlx::postgres::PgRow,
    source: Option<&str>,
) -> Option<SearchResult> {
    let source_kind: Option<String> = row.try_get("source_kind").ok()?;
    match source_kind.as_deref()? {
        "tool_call" | "tool_result" | "tool_error" => row_to_tool_search_result(row, source),
        _ => row_to_search_result(row, source),
    }
}

fn row_to_tool_search_result(
    row: sqlx::postgres::PgRow,
    source: Option<&str>,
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
        score: combined_score(lexical_score, semantic_score),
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
    })
}

fn snippet(text: &str) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    const MAX: usize = 320;
    if text.chars().count() <= MAX {
        return text;
    }
    let mut out = text.chars().take(MAX).collect::<String>();
    out.push_str("...");
    out
}

fn combined_score(lexical: Option<f32>, semantic: Option<f32>) -> f32 {
    match (lexical, semantic) {
        (Some(l), Some(s)) => (l * 0.45) + (s * 0.55),
        (Some(l), None) => l,
        (None, Some(s)) => s,
        (None, None) => 0.0,
    }
}

async fn finalize_results(
    pool: &Pool,
    results: &mut Vec<SearchResult>,
    limit: i64,
    include_low_value: bool,
) -> Result<(), RetrievalError> {
    results.sort_by(|left, right| {
        right
            .score
            .partial_cmp(&left.score)
            .unwrap_or(Ordering::Equal)
            .then_with(|| right.timestamp.cmp(&left.timestamp))
    });
    results.truncate(limit as usize);
    for result in results {
        if let Some(turn_id) = result.turn_id {
            result.evidence = load_evidence(
                pool,
                result.agent_session_uuid,
                turn_id,
                include_low_value,
                Some(24),
            )
            .await?;
        }
    }
    Ok(())
}

pub(super) async fn load_evidence(
    pool: &Pool,
    session_uuid: Uuid,
    turn_id: i64,
    include_low_value: bool,
    operation_limit: Option<i64>,
) -> Result<Option<EvidencePacket>, RetrievalError> {
    let low_value_tool_names = low_value_tool_names();
    let turn = sqlx::query(
        "SELECT tt.preview, tt.start_timestamp, tt.end_timestamp, \
                (cs.purged_at IS NOT NULL) AS archived \
           FROM timeline_turns tt \
           JOIN visible_sessions($3) cs ON cs.session_uuid = tt.session_uuid \
          WHERE tt.session_uuid = $1 AND tt.turn_id = $2",
    )
    .bind(session_uuid)
    .bind(turn_id)
    .bind(crate::tenant::current())
    .fetch_optional(pool)
    .await?;
    let Some(turn) = turn else {
        return Ok(None);
    };
    let operation_rows = sqlx::query(
        "SELECT operation_ord, name, operation_category, operation_type, is_error, result_is_error, \
                left(COALESCE(input->>'cmd', input->>'command', input->>'file_path', \
                              input->>'path', input->>'pattern', input->>'query', \
                              input->>'description'), 120) AS summary \
           FROM timeline_operations \
          WHERE session_uuid = $1 AND turn_id = $2 \
            AND ($3::BOOLEAN OR NOT ( \
                 lower(COALESCE(name, '')) = ANY($4::TEXT[]) \
                 OR lower(COALESCE(raw_name, '')) = ANY($4::TEXT[]) \
                 OR lower(COALESCE(operation_type, '')) = ANY($4::TEXT[]) \
            )) \
          ORDER BY operation_ord ASC \
          LIMIT $5",
    )
    .bind(session_uuid)
    .bind(turn_id)
    .bind(include_low_value)
    .bind(&low_value_tool_names)
    .bind(operation_limit)
    .fetch_all(pool)
    .await?;
    // An archived turn's touches live in its digest, keyed the same way.
    let file_rows = sqlx::query(
        "SELECT repo_name, repo_rel_path, touch_kind, is_write \
           FROM timeline_file_touches \
          WHERE session_uuid = $1 AND turn_id = $2 \
          ORDER BY touch_ord ASC \
          LIMIT 48",
    )
    .bind(session_uuid)
    .bind(turn_id)
    .fetch_all(pool)
    .await?;
    let archived: bool = turn.try_get("archived").unwrap_or(false);
    let file_rows = if archived && file_rows.is_empty() {
        sqlx::query(
            "SELECT f ->> 'repo' AS repo_name, f ->> 'path' AS repo_rel_path, \
                    f ->> 'kind' AS touch_kind, COALESCE((f ->> 'write')::BOOLEAN, FALSE) AS is_write \
               FROM timeline_turns tt \
               CROSS JOIN LATERAL jsonb_array_elements(tt.files_json) f \
              WHERE tt.session_uuid = $1 AND tt.turn_id = $2 \
              LIMIT 48",
        )
        .bind(session_uuid)
        .bind(turn_id)
        .fetch_all(pool)
        .await?
    } else {
        file_rows
    };
    Ok(Some(EvidencePacket {
        archived,
        turn_preview: turn.try_get("preview").ok(),
        turn_start_timestamp: turn.try_get("start_timestamp").ok(),
        turn_end_timestamp: turn.try_get("end_timestamp").ok(),
        operations: operation_rows
            .into_iter()
            .map(|row| EvidenceOperation {
                operation_ord: row.get("operation_ord"),
                name: row.try_get("name").unwrap_or_default(),
                operation_category: row.try_get("operation_category").ok().flatten(),
                operation_type: row.try_get("operation_type").ok().flatten(),
                is_error: row.try_get::<bool, _>("is_error").unwrap_or(false)
                    || row.try_get::<bool, _>("result_is_error").unwrap_or(false),
                summary: row
                    .try_get::<Option<String>, _>("summary")
                    .ok()
                    .flatten()
                    .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
                    .filter(|s| !s.is_empty()),
            })
            .collect(),
        file_touches: file_rows
            .into_iter()
            .map(|row| EvidenceFileTouch {
                repo: row.try_get("repo_name").unwrap_or_default(),
                path: row.try_get("repo_rel_path").unwrap_or_default(),
                touch_kind: row.try_get("touch_kind").unwrap_or_default(),
                is_write: row.try_get("is_write").unwrap_or(false),
            })
            .collect(),
    }))
}
