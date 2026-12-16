use std::collections::HashSet;
use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::Json;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use uuid::Uuid;

use super::routes::{repo_path, ApiError, ApiResult};
use crate::ingest::{
    self, resolve_session_target, OperationCategory, ProjectionFilters, SessionLookup,
    SpeakerFacet, TimelineSummaryResponse, TimelineTurn, TimelineTurnDetailResponse,
};
use crate::AppState;

#[derive(Deserialize)]
pub(super) struct TimelineQuery {
    #[serde(default)]
    session: Option<Uuid>,
    #[serde(default)]
    claude_session: Option<Uuid>,
    #[serde(default)]
    hide_speakers: Option<String>,
    #[serde(default)]
    hide_categories: Option<String>,
    #[serde(default)]
    errors_only: Option<bool>,
    #[serde(default)]
    show_bookkeeping: Option<bool>,
    #[serde(default)]
    show_sidechain: Option<bool>,
    #[serde(default)]
    file_path: Option<String>,
    /// Turn detail only: return the records changed after this revision.
    #[serde(default)]
    since: Option<i64>,
    /// Session turns only: the turn ids to return (comma-separated).
    #[serde(default)]
    ids: Option<String>,
}

pub(super) async fn session_timeline(
    State(state): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    Query(q): Query<TimelineQuery>,
) -> ApiResult<Json<TimelineSummaryResponse>> {
    let resolved = resolve_session_target(&state.pool, id, q.session.or(q.claude_session)).await?;

    let resolved = match resolved {
        SessionLookup::Resolved(resolved) => resolved,
        SessionLookup::NoSession => {
            return Ok(Json(TimelineSummaryResponse {
                session_uuid: None,
                session_agent: None,
                total_event_count: 0,
                turns: Vec::new(),
                archived_at: None,
            }));
        }
        SessionLookup::MissingPty => return Err(ApiError::NotFound),
    };

    let mut response =
        ingest::load_timeline_summary_response(&state.pool, resolved.session_uuid, &filters_for(q))
            .await?;
    let meta = ingest::load_timeline_session_meta(&state.pool, resolved.session_uuid).await?;
    ingest::annotate_timeline_summaries(&mut response.turns, &meta);
    response.session_uuid = Some(resolved.session_uuid);
    response.session_agent = resolved.session_agent;
    response.archived_at = meta.archived_at;
    Ok(Json(response))
}

pub(super) async fn session_timeline_turn(
    State(state): State<Arc<AppState>>,
    Path((id, turn_id)): Path<(Uuid, i64)>,
    Query(q): Query<TimelineQuery>,
) -> ApiResult<Json<TimelineTurnDetailResponse>> {
    let resolved = resolve_session_target(&state.pool, id, q.session.or(q.claude_session)).await?;

    let resolved = match resolved {
        SessionLookup::Resolved(resolved) => resolved,
        SessionLookup::NoSession | SessionLookup::MissingPty => {
            return Err(ApiError::NotFound);
        }
    };

    turn_detail_response(&state, resolved.session_uuid, turn_id, q).await
}

/// One turn, whole or as its changes after `since`.
async fn turn_detail_response(
    state: &AppState,
    session_uuid: Uuid,
    turn_id: i64,
    q: TimelineQuery,
) -> ApiResult<Json<TimelineTurnDetailResponse>> {
    let since = q.since;
    let Some(mut view) =
        ingest::load_timeline_turn_view(&state.pool, session_uuid, turn_id, &filters_for(q), since)
            .await?
    else {
        return Err(ApiError::NotFound);
    };
    let meta = ingest::load_timeline_session_meta(&state.pool, session_uuid).await?;
    ingest::annotate_timeline_turns(std::slice::from_mut(&mut view.turn), &meta);
    Ok(Json(TimelineTurnDetailResponse {
        session_uuid,
        session_agent: meta.session_agent,
        turn: view.turn,
        archived_at: meta.archived_at,
        through: view.through,
        since,
    }))
}

#[derive(Serialize)]
pub(super) struct SessionTurnsResponse {
    session_uuid: Uuid,
    session_agent: Option<String>,
    through: i64,
    turns: Vec<TimelineTurn>,
}

/// A child transcript by reference: a whole spawned session, or the listed
/// sidechain turns of one. Sidechain turns are always included.
pub(super) async fn session_turns(
    State(state): State<Arc<AppState>>,
    Path(session_uuid): Path<Uuid>,
    Query(q): Query<TimelineQuery>,
) -> ApiResult<Json<SessionTurnsResponse>> {
    require_personal_session(&state.pool, session_uuid).await?;
    let ids: Option<Vec<i64>> = q.ids.as_deref().map(|raw| {
        raw.split(',')
            .filter_map(|id| id.trim().parse().ok())
            .collect()
    });
    let mut filters = filters_for(q);
    filters.show_sidechain = true;
    let meta = ingest::load_timeline_session_meta(&state.pool, session_uuid)
        .await
        .map_err(|_| ApiError::NotFound)?;
    let (through, mut turns) =
        ingest::load_session_turns(&state.pool, session_uuid, ids.as_deref(), &filters).await?;
    ingest::annotate_timeline_turns(&mut turns, &meta);
    Ok(Json(SessionTurnsResponse {
        session_uuid,
        session_agent: meta.session_agent,
        through,
        turns,
    }))
}

pub(super) async fn repo_timeline(
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
    Query(q): Query<TimelineQuery>,
) -> ApiResult<Json<TimelineSummaryResponse>> {
    let _ = repo_path(&state, &name)?;
    let response =
        ingest::load_repo_timeline_summary_response(&state.pool, &name, &filters_for(q)).await?;
    Ok(Json(response))
}

pub(super) async fn repo_timeline_turn(
    State(state): State<Arc<AppState>>,
    Path((name, session_uuid, turn_id)): Path<(String, Uuid, i64)>,
    Query(q): Query<TimelineQuery>,
) -> ApiResult<Json<TimelineTurnDetailResponse>> {
    let _ = repo_path(&state, &name)?;
    ensure_session_belongs_to_repo(&state, session_uuid, &name).await?;
    turn_detail_response(&state, session_uuid, turn_id, q).await
}

#[derive(Deserialize)]
pub(super) struct MonitorTimelineRequest {
    #[serde(default)]
    session_ids: Vec<Uuid>,
    #[serde(default)]
    hidden_speakers: Vec<String>,
    #[serde(default)]
    hidden_operation_categories: Vec<String>,
    #[serde(default)]
    errors_only: bool,
    #[serde(default)]
    show_bookkeeping: bool,
    #[serde(default)]
    show_sidechain: bool,
    #[serde(default)]
    file_path: String,
}

#[derive(Serialize)]
pub(super) struct MonitorTimelineResponse {
    generated_at: DateTime<Utc>,
    sessions: Vec<MonitorSessionTurnView>,
}

#[derive(Serialize)]
pub(super) struct MonitorSessionTurnView {
    pty_session_id: Uuid,
    repo: String,
    label: Option<String>,
    pty_state: String,
    current_session_uuid: Option<Uuid>,
    current_session_agent: Option<String>,
    total_event_count: i64,
    turn: Option<TimelineTurn>,
}

#[derive(FromRow)]
struct MonitorSessionRow {
    pty_session_id: Uuid,
    repo: String,
    label: Option<String>,
    pty_state: String,
    current_session_uuid: Option<Uuid>,
    current_session_agent: Option<String>,
}

pub(super) async fn monitor_timeline(
    State(state): State<Arc<AppState>>,
    Json(req): Json<MonitorTimelineRequest>,
) -> ApiResult<Json<MonitorTimelineResponse>> {
    if req.session_ids.len() > 64 {
        return Err(ApiError::BadRequest(
            "monitor supports at most 64 sessions".into(),
        ));
    }

    let filters = monitor_filters_for(&req);
    let mut rows = load_monitor_session_rows(&state, &req.session_ids).await?;
    rows.sort_by_key(|row| {
        req.session_ids
            .iter()
            .position(|id| *id == row.pty_session_id)
            .unwrap_or(usize::MAX)
    });

    let mut sessions = Vec::with_capacity(rows.len());
    for row in rows {
        let mut total_event_count = 0;
        let turn = match row.current_session_uuid {
            Some(session_uuid) => {
                let summary =
                    ingest::load_timeline_summary_response(&state.pool, session_uuid, &filters)
                        .await?;
                total_event_count = summary.total_event_count;
                match summary.turns.last() {
                    Some(latest) => {
                        let mut turn = ingest::load_timeline_turn_detail(
                            &state.pool,
                            session_uuid,
                            latest.id,
                            &filters,
                        )
                        .await?;
                        if let Some(turn) = turn.as_mut() {
                            let meta =
                                ingest::load_timeline_session_meta(&state.pool, session_uuid)
                                    .await?;
                            ingest::annotate_timeline_turns(std::slice::from_mut(turn), &meta);
                        }
                        turn
                    }
                    None => None,
                }
            }
            None => None,
        };

        sessions.push(MonitorSessionTurnView {
            pty_session_id: row.pty_session_id,
            repo: row.repo,
            label: row.label,
            pty_state: row.pty_state,
            current_session_uuid: row.current_session_uuid,
            current_session_agent: row.current_session_agent,
            total_event_count,
            turn,
        });
    }

    sessions.sort_by(|left, right| match (&left.turn, &right.turn) {
        (Some(left_turn), Some(right_turn)) => right_turn
            .end_timestamp
            .cmp(&left_turn.end_timestamp)
            .then_with(|| left.pty_session_id.cmp(&right.pty_session_id)),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => left.pty_session_id.cmp(&right.pty_session_id),
    });

    Ok(Json(MonitorTimelineResponse {
        generated_at: Utc::now(),
        sessions,
    }))
}

async fn load_monitor_session_rows(
    state: &AppState,
    session_ids: &[Uuid],
) -> ApiResult<Vec<MonitorSessionRow>> {
    if session_ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows = sqlx::query_as(
        "SELECT ps.id AS pty_session_id, ps.repo, ps.label, ps.state AS pty_state, \
                s.session_uuid AS current_session_uuid, \
                CASE WHEN s.session_uuid IS NOT NULL THEN ps.current_session_agent END AS current_session_agent \
           FROM pty_sessions ps \
           LEFT JOIN visible_sessions('personal') s ON s.session_uuid = ps.current_session_uuid \
          WHERE ps.id = ANY($1) AND ps.state <> 'deleted' AND owner_visible(ps.id, 'personal')",
    )
    .bind(session_ids)
    .fetch_all(&state.pool)
    .await
    .map_err(ApiError::Db)?;
    Ok(rows)
}

pub(super) async fn require_personal_session(pool: &crate::db::Pool, id: Uuid) -> ApiResult<()> {
    let visible: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM visible_sessions('personal') WHERE session_uuid = $1)",
    )
    .bind(id)
    .fetch_one(pool)
    .await?;
    if !visible {
        return Err(ApiError::NotFound);
    }
    Ok(())
}

async fn ensure_session_belongs_to_repo(
    state: &AppState,
    session_uuid: Uuid,
    repo_name: &str,
) -> ApiResult<()> {
    // A repo session, or a session one of them spawned: the sidechain view
    // lists child turns beside their parent's.
    let exists: Option<(Uuid,)> = sqlx::query_as(
        "WITH RECURSIVE up(session_uuid) AS ( \
             SELECT session_uuid FROM visible_sessions('personal') WHERE session_uuid = $1 \
             UNION \
             SELECT l.session_uuid FROM timeline_child_links l \
               JOIN visible_sessions('personal') parent ON parent.session_uuid = l.session_uuid \
               JOIN up ON l.child_session_uuid = up.session_uuid \
              WHERE l.child_turn_id < 0 \
         ) \
         SELECT cs.session_uuid \
           FROM up \
           JOIN visible_sessions('personal') cs ON cs.session_uuid = up.session_uuid \
           JOIN pty_sessions ps ON ps.id = cs.pty_session_id \
          WHERE ps.repo = $2 \
            AND NOT EXISTS ( \
                SELECT 1 \
                  FROM events meta \
                 WHERE meta.session_uuid = cs.session_uuid \
                   AND meta.agent = 'codex' \
                   AND meta.kind = 'session_meta' \
                   AND meta.payload #> '{payload,source,subagent}' IS NOT NULL \
            ) \
          LIMIT 1",
    )
    .bind(session_uuid)
    .bind(repo_name)
    .fetch_optional(&state.pool)
    .await
    .map_err(ApiError::Db)?;
    if exists.is_some() {
        Ok(())
    } else {
        Err(ApiError::NotFound)
    }
}

fn filters_for(query: TimelineQuery) -> ProjectionFilters {
    ProjectionFilters {
        hidden_speakers: parse_hidden_speakers(query.hide_speakers.as_deref()),
        hidden_operation_categories: parse_hidden_categories(query.hide_categories.as_deref()),
        errors_only: query.errors_only.unwrap_or(false),
        show_bookkeeping: query.show_bookkeeping.unwrap_or(false),
        show_sidechain: query.show_sidechain.unwrap_or(false),
        file_path: query.file_path.unwrap_or_default(),
    }
}

fn monitor_filters_for(query: &MonitorTimelineRequest) -> ProjectionFilters {
    ProjectionFilters {
        hidden_speakers: query
            .hidden_speakers
            .iter()
            .filter_map(|value| speaker_facet(value))
            .collect(),
        hidden_operation_categories: query
            .hidden_operation_categories
            .iter()
            .filter_map(|value| OperationCategory::parse(value))
            .collect(),
        errors_only: query.errors_only,
        show_bookkeeping: query.show_bookkeeping,
        show_sidechain: query.show_sidechain,
        file_path: query.file_path.clone(),
    }
}

fn parse_hidden_speakers(raw: Option<&str>) -> HashSet<SpeakerFacet> {
    let mut out = HashSet::new();
    for value in raw.unwrap_or_default().split(',').map(str::trim) {
        if let Some(facet) = speaker_facet(value) {
            out.insert(facet);
        }
    }
    out
}

fn speaker_facet(value: &str) -> Option<SpeakerFacet> {
    match value {
        "user" => Some(SpeakerFacet::User),
        "assistant" => Some(SpeakerFacet::Assistant),
        "tool_result" => Some(SpeakerFacet::ToolResult),
        _ => None,
    }
}

fn parse_hidden_categories(raw: Option<&str>) -> HashSet<OperationCategory> {
    raw.unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter_map(OperationCategory::parse)
        .collect()
}
