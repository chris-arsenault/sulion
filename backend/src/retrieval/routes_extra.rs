use super::*;

#[derive(Debug, Deserialize)]
pub(super) struct SessionsQuery {
    repo: Option<String>,
    agent: Option<String>,
    limit: Option<i64>,
}

#[derive(Debug, Serialize)]
pub(super) struct SessionView {
    agent_session_uuid: Uuid,
    agent: String,
    repo: Option<String>,
    pty_session_id: Option<Uuid>,
    model: Option<String>,
    cwd: Option<String>,
    started_at: DateTime<Utc>,
    turn_count: i64,
    total_event_count: i64,
    latest_event_at: Option<DateTime<Utc>>,
    topics: Value,
}

pub(super) async fn sessions_route(
    State(state): State<Arc<RetrievalState>>,
    Query(query): Query<SessionsQuery>,
) -> Result<Json<Vec<SessionView>>, RetrievalError> {
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let rows = sqlx::query(
        "SELECT cs.session_uuid, cs.agent, cs.pty_session_id, \
                COALESCE(ps.repo, CASE WHEN asm.cwd LIKE '/home/sulion/repos/%' THEN split_part(substr(asm.cwd, length('/home/sulion/repos/') + 1), '/', 1) WHEN asm.cwd LIKE '/home/sulion/workspaces/%' THEN split_part(substr(asm.cwd, length('/home/sulion/workspaces/') + 1), '/', 1) ELSE NULL END) AS repo, \
                asm.model, asm.cwd, cs.started_at, \
                COALESCE(tss.turn_count, 0)::BIGINT AS turn_count, \
                COALESCE(tss.total_event_count, 0)::BIGINT AS total_event_count, \
                tss.latest_event_at,
                COALESCE((SELECT jsonb_agg(jsonb_build_object('subject', t.subject,
                         'first_turn', t.first_turn, 'last_turn', t.last_turn, 'turn_ids', t.turn_ids)
                         ORDER BY t.first_turn)
                     FROM session_topics t JOIN closed_topic_sessions s USING (session_uuid, generation, revision)
                    WHERE t.session_uuid = cs.session_uuid), '[]') AS topics \
           FROM visible_sessions($4) cs \
           LEFT JOIN pty_sessions ps ON ps.id = cs.pty_session_id \
           LEFT JOIN agent_session_metadata asm ON asm.session_uuid = cs.session_uuid \
           LEFT JOIN timeline_session_state tss ON tss.session_uuid = cs.session_uuid \
          WHERE ($1::TEXT IS NULL OR COALESCE(ps.repo, CASE WHEN asm.cwd LIKE '/home/sulion/repos/%' THEN split_part(substr(asm.cwd, length('/home/sulion/repos/') + 1), '/', 1) WHEN asm.cwd LIKE '/home/sulion/workspaces/%' THEN split_part(substr(asm.cwd, length('/home/sulion/workspaces/') + 1), '/', 1) ELSE NULL END) = $1) \
            AND ($2::TEXT IS NULL OR cs.agent = $2) \
          ORDER BY tss.latest_event_at DESC NULLS LAST, cs.started_at DESC \
          LIMIT $3",
    )
    .bind(query.repo.as_deref())
    .bind(query.agent.as_deref())
    .bind(limit)
    .bind(crate::tenant::current()).fetch_all(&state.pool)
    .await?;
    Ok(Json(
        rows.into_iter()
            .map(|row| SessionView {
                agent_session_uuid: row.try_get("session_uuid").unwrap(),
                agent: row.try_get("agent").unwrap_or_default(),
                repo: row.try_get("repo").ok().flatten(),
                pty_session_id: row.try_get("pty_session_id").ok().flatten(),
                model: row.try_get("model").ok().flatten(),
                cwd: row.try_get("cwd").ok().flatten(),
                started_at: row.try_get("started_at").unwrap(),
                turn_count: row.try_get("turn_count").unwrap_or(0),
                total_event_count: row.try_get("total_event_count").unwrap_or(0),
                latest_event_at: row.try_get("latest_event_at").ok().flatten(),
                topics: row.get("topics"),
            })
            .collect(),
    ))
}

#[derive(Debug, Deserialize)]
pub(super) struct FileHistoryQuery {
    repo: String,
    path: String,
    limit: Option<i64>,
}

#[derive(Debug, Serialize)]
pub(super) struct FileHistoryItem {
    agent_session_uuid: Uuid,
    turn_id: i64,
    timestamp: DateTime<Utc>,
    preview: String,
    touch_kind: String,
    is_write: bool,
    change_kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    commit_sha: Option<String>,
}

pub(super) async fn file_history_route(
    State(state): State<Arc<RetrievalState>>,
    Query(query): Query<FileHistoryQuery>,
) -> Result<Json<Vec<FileHistoryItem>>, RetrievalError> {
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    // Live sessions keep per-touch rows; purged sessions keep the same facts
    // folded into each turn's digest.
    let rows = sqlx::query(
        "SELECT session_uuid, turn_id, end_timestamp, preview, touch_kind, is_write, \
                change_kind, commit_sha FROM ( \
            SELECT ft.session_uuid, ft.turn_id, tt.end_timestamp, tt.preview, \
                   ft.touch_kind, ft.is_write, ft.change_kind, ft.commit_sha \
              FROM timeline_file_touches ft JOIN visible_sessions($4) vs ON vs.session_uuid=ft.session_uuid \
              JOIN timeline_turns tt ON tt.session_uuid = ft.session_uuid AND tt.turn_id = ft.turn_id \
             WHERE ft.repo_name = $1 AND ft.repo_rel_path = $2 \
            UNION ALL \
            SELECT tt.session_uuid, tt.turn_id, tt.end_timestamp, tt.preview, \
                   f ->> 'kind' AS touch_kind, COALESCE((f ->> 'write')::BOOLEAN, FALSE) AS is_write, \
                   COALESCE(f ->> 'change_kind', CASE WHEN COALESCE((f ->> 'write')::BOOLEAN, FALSE) \
                       THEN 'confirmed_edit' ELSE 'reference' END) AS change_kind, \
                   f ->> 'commit_sha' AS commit_sha \
              FROM timeline_turns tt \
              JOIN visible_sessions($4) cs ON cs.session_uuid = tt.session_uuid \
              CROSS JOIN LATERAL jsonb_array_elements(tt.files_json) f \
             WHERE cs.purged_at IS NOT NULL \
               AND tt.files_json @> jsonb_build_array(jsonb_build_object('repo', $1::TEXT, 'path', $2::TEXT)) \
               AND f ->> 'repo' = $1 AND f ->> 'path' = $2 \
         ) touches \
          ORDER BY end_timestamp DESC \
          LIMIT $3",
    )
    .bind(&query.repo)
    .bind(&query.path)
    .bind(limit)
    .bind(crate::tenant::current()).fetch_all(&state.pool)
    .await?;
    Ok(Json(
        rows.into_iter()
            .map(|row| FileHistoryItem {
                agent_session_uuid: row.try_get("session_uuid").unwrap(),
                turn_id: row.try_get("turn_id").unwrap_or(0),
                timestamp: row.try_get("end_timestamp").unwrap(),
                preview: row.try_get("preview").unwrap_or_default(),
                touch_kind: row.try_get("touch_kind").unwrap_or_default(),
                is_write: row.try_get("is_write").unwrap_or(false),
                change_kind: row
                    .try_get("change_kind")
                    .unwrap_or_else(|_| "reference".to_string()),
                commit_sha: row.try_get("commit_sha").ok().flatten(),
            })
            .collect(),
    ))
}

#[derive(Debug, Deserialize)]
pub(super) struct FacetsQuery {
    repo: Option<String>,
    since: Option<DateTime<Utc>>,
    until: Option<DateTime<Utc>>,
}

#[derive(Debug, Serialize)]
pub(super) struct FacetsResponse {
    agents: Vec<FacetCount>,
    operation_categories: Vec<FacetCount>,
    files: Vec<FacetCount>,
}

#[derive(Debug, Serialize)]
pub(super) struct FacetCount {
    value: String,
    count: i64,
}

pub(super) async fn facets_route(
    State(state): State<Arc<RetrievalState>>,
    Query(query): Query<FacetsQuery>,
) -> Result<Json<FacetsResponse>, RetrievalError> {
    let agent_rows = sqlx::query(
        "SELECT cs.agent AS value, COUNT(*)::BIGINT AS count \
           FROM visible_sessions($2) cs \
           LEFT JOIN pty_sessions ps ON ps.id = cs.pty_session_id \
           LEFT JOIN agent_session_metadata asm ON asm.session_uuid = cs.session_uuid \
          WHERE ($1::TEXT IS NULL OR COALESCE(ps.repo, CASE WHEN asm.cwd LIKE '/home/sulion/repos/%' THEN split_part(substr(asm.cwd, length('/home/sulion/repos/') + 1), '/', 1) WHEN asm.cwd LIKE '/home/sulion/workspaces/%' THEN split_part(substr(asm.cwd, length('/home/sulion/workspaces/') + 1), '/', 1) ELSE NULL END) = $1) \
          GROUP BY cs.agent \
          ORDER BY count DESC",
    )
    .bind(query.repo.as_deref())
    .bind(crate::tenant::current()).fetch_all(&state.pool)
    .await?;
    let category_rows = sqlx::query(
        "SELECT COALESCE(o.operation_category, 'other') AS value, COUNT(*)::BIGINT AS count \
           FROM timeline_operations o \
           JOIN timeline_turns tt ON tt.session_uuid = o.session_uuid AND tt.turn_id = o.turn_id \
           JOIN visible_sessions($4) cs ON cs.session_uuid = o.session_uuid \
           LEFT JOIN pty_sessions ps ON ps.id = cs.pty_session_id \
           LEFT JOIN agent_session_metadata asm ON asm.session_uuid = cs.session_uuid \
          WHERE ($1::TEXT IS NULL OR COALESCE(ps.repo, CASE WHEN asm.cwd LIKE '/home/sulion/repos/%' THEN split_part(substr(asm.cwd, length('/home/sulion/repos/') + 1), '/', 1) WHEN asm.cwd LIKE '/home/sulion/workspaces/%' THEN split_part(substr(asm.cwd, length('/home/sulion/workspaces/') + 1), '/', 1) ELSE NULL END) = $1) \
            AND ($2::TIMESTAMPTZ IS NULL OR tt.end_timestamp >= $2) \
            AND ($3::TIMESTAMPTZ IS NULL OR tt.end_timestamp <= $3) \
          GROUP BY COALESCE(o.operation_category, 'other') \
          ORDER BY count DESC",
    )
    .bind(query.repo.as_deref())
    .bind(query.since)
    .bind(query.until)
    .bind(crate::tenant::current()).fetch_all(&state.pool)
    .await?;
    let file_rows = sqlx::query(
        "SELECT ft.repo_rel_path AS value, COUNT(*)::BIGINT AS count \
           FROM timeline_file_touches ft JOIN visible_sessions($4) vs ON vs.session_uuid=ft.session_uuid \
           JOIN timeline_turns tt ON tt.session_uuid = ft.session_uuid AND tt.turn_id = ft.turn_id \
          WHERE ($1::TEXT IS NULL OR ft.repo_name = $1) \
            AND ($2::TIMESTAMPTZ IS NULL OR tt.end_timestamp >= $2) \
            AND ($3::TIMESTAMPTZ IS NULL OR tt.end_timestamp <= $3) \
          GROUP BY ft.repo_rel_path \
          ORDER BY count DESC \
          LIMIT 100",
    )
    .bind(query.repo.as_deref())
    .bind(query.since)
    .bind(query.until)
    .bind(crate::tenant::current()).fetch_all(&state.pool)
    .await?;
    Ok(Json(FacetsResponse {
        agents: rows_to_facets(agent_rows),
        operation_categories: rows_to_facets(category_rows),
        files: rows_to_facets(file_rows),
    }))
}

fn rows_to_facets(rows: Vec<sqlx::postgres::PgRow>) -> Vec<FacetCount> {
    rows.into_iter()
        .map(|row| FacetCount {
            value: row.try_get("value").unwrap_or_default(),
            count: row.try_get("count").unwrap_or(0),
        })
        .collect()
}

#[derive(Debug, Deserialize)]
pub(super) struct TurnQuery {
    agent_session_uuid: Uuid,
    turn_id: i64,
}

#[derive(Deserialize)]
pub(super) struct OperationQuery {
    agent_session_uuid: Uuid,
    turn_id: i64,
    operation_ord: i32,
}

pub(super) async fn operation_route(
    State(state): State<Arc<RetrievalState>>,
    Query(query): Query<OperationQuery>,
) -> Result<Json<Value>, RetrievalError> {
    if !sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM visible_sessions($1) WHERE session_uuid=$2)",
    )
    .bind(crate::tenant::current())
    .bind(query.agent_session_uuid)
    .fetch_one(&state.pool)
    .await?
    {
        return Err(RetrievalError::bad_request("turn not found"));
    }
    let pair = crate::ingest::turn_stream::operation_by_number(
        &state.pool,
        query.agent_session_uuid,
        query.turn_id,
        query.operation_ord,
    )
    .await?;
    let result = pair.as_ref().and_then(|p| p.result.as_ref());
    let status = match &pair {
        Some(_) if result.is_some() => "retained",
        Some(p) if p.is_pending => "pending",
        Some(_) => "no_retained_output",
        None => {
            let archived: Option<bool> = sqlx::query_scalar("SELECT cs.purged_at IS NOT NULL FROM timeline_turns tt JOIN visible_sessions($3) cs USING(session_uuid) WHERE tt.session_uuid=$1 AND tt.turn_id=$2")
                .bind(query.agent_session_uuid).bind(query.turn_id).bind(crate::tenant::current()).fetch_optional(&state.pool).await?;
            match archived {
                Some(true) => "archived",
                Some(false) => {
                    return Err(RetrievalError::bad_request("operation not found in turn"))
                }
                None => return Err(RetrievalError::bad_request("turn not found")),
            }
        }
    };
    Ok(Json(
        serde_json::json!({"agent_session_uuid":query.agent_session_uuid, "turn_id":query.turn_id,
        "operation_ord":query.operation_ord, "name":pair.as_ref().map(|p| &p.name), "status":status,
        "content":result.and_then(|r| r.content.as_ref()), "payload":result.and_then(|r| r.payload.as_ref()),
        "is_error":pair.as_ref().map(|p| p.is_error || result.is_some_and(|r| r.is_error))}),
    ))
}

#[derive(Debug, Serialize)]
pub(super) struct TurnResponse {
    agent_session_uuid: Uuid,
    turn_id: i64,
    preview: String,
    markdown: String,
    evidence: Option<EvidencePacket>,
    /// The session was purged to its digest; the markdown is intact but
    /// tool output and per-operation detail need `sulion archive restore`.
    archived: bool,
}

pub(super) async fn turn_route(
    State(state): State<Arc<RetrievalState>>,
    Query(query): Query<TurnQuery>,
) -> Result<Json<TurnResponse>, RetrievalError> {
    let row = sqlx::query(
        "SELECT tt.preview, tt.markdown, (cs.purged_at IS NOT NULL) AS archived \
           FROM timeline_turns tt \
           JOIN visible_sessions($3) cs ON cs.session_uuid = tt.session_uuid \
          WHERE tt.session_uuid = $1 AND tt.turn_id = $2",
    )
    .bind(query.agent_session_uuid)
    .bind(query.turn_id)
    .bind(crate::tenant::current())
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| RetrievalError::bad_request("turn not found"))?;
    // Only a purged turn stores its digest; a live one composes it.
    let mut markdown: String = row.try_get("markdown").unwrap_or_default();
    if markdown.is_empty() {
        let unfiltered = crate::ingest::ProjectionFilters {
            show_bookkeeping: true,
            show_sidechain: true,
            ..Default::default()
        };
        markdown = crate::ingest::load_timeline_turn_detail(
            &state.pool,
            query.agent_session_uuid,
            query.turn_id,
            &unfiltered,
        )
        .await?
        .map(|turn| turn.markdown)
        .unwrap_or_default();
    }
    Ok(Json(TurnResponse {
        agent_session_uuid: query.agent_session_uuid,
        turn_id: query.turn_id,
        preview: row.try_get("preview").unwrap_or_default(),
        markdown,
        evidence: load_evidence(
            &state.pool,
            query.agent_session_uuid,
            query.turn_id,
            true,
            None,
            None,
            None,
        )
        .await?,
        archived: row.try_get("archived").unwrap_or(false),
    }))
}
