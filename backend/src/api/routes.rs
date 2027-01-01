//! REST routing hub. The individual handlers live in sibling modules
//! (`session_routes`, `repo_routes`, `plan_routes`, `library_routes`,
//! `timeline_routes`, `future_prompt_routes`); this file only wires
//! the URL layout, owns the `ApiError` type shared across them, and
//! carries a couple of helpers used by more than one module.
//!
//! The ingester is the sole JSONL reader (see `crate::ingest::ingester`) —
//! every handler under this tree reads from Postgres or the filesystem
//! under the user's repo/library roots, never the raw transcript.

use std::path::PathBuf;
use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};

use super::{
    admin_routes, future_prompt_routes, library_routes, meta_repo_routes, model_switch_routes,
    plan_routes, repo_lifecycle_routes, repo_routes, session_routes, submitted_prompt_routes,
    timeline_routes, workspace_routes,
};
use crate::AppState;

pub fn router() -> Router<Arc<AppState>> {
    use axum::routing::{delete, get, patch, post};
    Router::new()
        .route("/api/sessions", post(session_routes::create_session))
        .route(
            "/api/sessions/:id",
            delete(session_routes::delete_session).patch(session_routes::patch_session),
        )
        .route(
            "/api/sessions/:id/delete",
            post(session_routes::delete_session),
        )
        .route(
            "/api/sessions/:id/upgrade",
            post(session_routes::upgrade_session),
        )
        .route(
            "/api/sessions/:id/agent",
            post(session_routes::start_session_agent),
        )
        .route(
            "/api/sessions/:id/agent/interrupt",
            post(session_routes::interrupt_session_agent),
        )
        .route(
            "/api/sessions/:id/prompt",
            post(session_routes::send_session_prompt),
        )
        .route(
            "/api/sessions/:id/e2e/drop-ws",
            post(session_routes::drop_session_ws),
        )
        .route(
            "/api/sessions/:id/history",
            get(session_routes::session_history),
        )
        .route(
            "/api/sessions/:id/timeline",
            get(timeline_routes::session_timeline),
        )
        .route(
            "/api/sessions/:id/timeline/turns/:turn_id",
            get(timeline_routes::session_timeline_turn),
        )
        .route(
            "/api/timeline/sessions/:session_uuid/turns",
            get(timeline_routes::session_turns),
        )
        .route(
            "/api/sessions/:id/future-prompts",
            get(future_prompt_routes::list_future_prompts)
                .put(future_prompt_routes::create_future_prompt),
        )
        .route(
            "/api/sessions/:id/future-prompts/:item_id",
            delete(future_prompt_routes::delete_future_prompt)
                .patch(future_prompt_routes::update_future_prompt),
        )
        .route(
            "/api/sessions/:id/submitted-prompts",
            get(submitted_prompt_routes::list_submitted_prompts),
        )
        .route(
            "/api/sessions/:id/submitted-prompts/:item_id",
            delete(submitted_prompt_routes::dismiss_submitted_prompt),
        )
        .route(
            "/api/sessions/:id/model-switches",
            get(model_switch_routes::list_model_switches),
        )
        .route(
            "/api/sessions/:id/model-switches/:switch_id/acknowledge",
            post(model_switch_routes::acknowledge_model_switch),
        )
        .route("/api/repos", post(repo_routes::create_repo))
        .route("/api/meta-repos", post(meta_repo_routes::create_meta_repo))
        .route(
            "/api/meta-repos/:id",
            axum::routing::put(meta_repo_routes::update_meta_repo)
                .delete(meta_repo_routes::delete_meta_repo),
        )
        .route(
            "/api/repos/:name",
            patch(repo_lifecycle_routes::patch_repo).delete(repo_lifecycle_routes::delete_repo),
        )
        .route(
            "/api/repos/:name/timeline",
            get(timeline_routes::repo_timeline),
        )
        .route(
            "/api/repos/:name/timeline/turns/:session_uuid/:turn_id",
            get(timeline_routes::repo_timeline_turn),
        )
        .merge(plan_router())
        .merge(monitor_router())
        .merge(metrics_router())
        .merge(workspace_router())
        .route("/api/repos/:name/git/diff", get(repo_routes::get_repo_diff))
        .route(
            "/api/repos/:name/refresh",
            post(repo_routes::post_repo_refresh),
        )
        .route(
            "/api/repos/:name/dirty-paths",
            get(repo_routes::get_repo_dirty_paths),
        )
        .route(
            "/api/repos/:name/git/stage",
            post(repo_routes::post_repo_stage),
        )
        .route("/api/repos/:name/files", get(repo_routes::get_repo_files))
        .route("/api/repos/:name/file", get(repo_routes::get_repo_file))
        .route(
            "/api/repos/:name/file/raw",
            get(repo_routes::get_repo_file_raw),
        )
        .route(
            "/api/repos/:name/file-trace",
            get(repo_routes::get_repo_file_trace),
        )
        .route(
            "/api/repos/:name/upload",
            post(repo_routes::post_repo_upload).layer(repo_routes::upload_body_limit()),
        )
        .route(
            "/api/library/:kind",
            get(library_routes::list_library).put(library_routes::put_library_root),
        )
        .route(
            "/api/library/:kind/:slug",
            get(library_routes::get_library_entry)
                .put(library_routes::put_library_entry)
                .delete(library_routes::delete_library_entry),
        )
        .merge(admin_router())
}

fn monitor_router() -> Router<Arc<AppState>> {
    use axum::routing::post;
    Router::new()
        .route(
            "/api/monitor/timeline",
            post(timeline_routes::monitor_timeline),
        )
        .route(
            "/api/monitor/dev-servers",
            post(super::dev_servers::control),
        )
}

fn metrics_router() -> Router<Arc<AppState>> {
    use axum::routing::{get, put};
    Router::new()
        .route("/api/metrics", get(portfolio_metrics))
        .route("/api/metrics/tool-outcomes", get(tool_outcomes))
        .route("/api/metrics/dora", get(dora_metrics))
        .route("/api/metrics/deployments", get(dora_deployments))
        .route("/api/jobs", get(background_jobs))
        .route(
            "/api/metrics/deployments/:id/outcome",
            put(deployment_outcome),
        )
}

fn admin_router() -> Router<Arc<AppState>> {
    use axum::routing::{get, post};

    Router::new()
        .route("/api/admin/reindex", post(admin_routes::reindex))
        .route(
            "/api/admin/retrieval/reindex",
            post(admin_routes::retrieval_reindex),
        )
        .route("/api/admin/archive", get(admin_routes::archive_status))
        .route("/api/admin/archive/run", post(admin_routes::archive_run))
        .route(
            "/api/admin/archive/restore",
            post(admin_routes::archive_restore),
        )
        .route(
            "/api/admin/archive/verify",
            post(admin_routes::archive_verify),
        )
}

fn workspace_router() -> Router<Arc<AppState>> {
    use axum::routing::{get, post};

    Router::new()
        .route("/api/workspaces", get(workspace_routes::list_workspaces))
        .route(
            "/api/workspaces/:id",
            get(workspace_routes::get_workspace).delete(workspace_routes::delete_workspace),
        )
        .route(
            "/api/workspaces/:id/refresh",
            post(workspace_routes::post_workspace_refresh),
        )
        .route(
            "/api/workspaces/:id/dirty-paths",
            get(workspace_routes::get_workspace_dirty_paths),
        )
        .route(
            "/api/workspaces/:id/files",
            get(workspace_routes::get_workspace_files),
        )
        .route(
            "/api/workspaces/:id/file",
            get(workspace_routes::get_workspace_file),
        )
        .route(
            "/api/workspaces/:id/file/raw",
            get(workspace_routes::get_workspace_file_raw),
        )
        .route(
            "/api/workspaces/:id/file-trace",
            get(workspace_routes::get_workspace_file_trace),
        )
        .route(
            "/api/workspaces/:id/git/diff",
            get(workspace_routes::get_workspace_diff),
        )
        .route(
            "/api/workspaces/:id/git/stage",
            post(workspace_routes::post_workspace_stage),
        )
        .route(
            "/api/workspaces/:id/upload",
            post(workspace_routes::post_workspace_upload).layer(repo_routes::upload_body_limit()),
        )
}

fn plan_router() -> Router<Arc<AppState>> {
    use axum::routing::{delete, get, patch, post, put};

    Router::new()
        .route(
            "/api/repos/:name/plan-nodes",
            get(plan_routes::list_repo_nodes).post(plan_routes::create_repo_node),
        )
        .route(
            "/api/repos/:name/plan-nodes/tree",
            get(plan_routes::repo_node_tree),
        )
        .route(
            "/api/repos/:name/plan-nodes/ready",
            get(plan_routes::repo_ready_nodes),
        )
        .route(
            "/api/repos/:name/plan-nodes/questions",
            get(plan_routes::repo_open_questions),
        )
        .route(
            "/api/repos/:name/plan-nodes/workers",
            get(plan_routes::repo_workers),
        )
        .route(
            "/api/repos/:name/plan-patch",
            post(plan_routes::apply_repo_patch),
        )
        .route(
            "/api/plan-nodes/:id",
            get(plan_routes::get_node).patch(plan_routes::edit_node),
        )
        .route("/api/plan-nodes/:id/move", post(plan_routes::move_node))
        .route(
            "/api/plan-nodes/:id/dependencies",
            post(plan_routes::add_dependency),
        )
        .route(
            "/api/plan-nodes/:id/dependencies/:dep_id",
            delete(plan_routes::remove_dependency),
        )
        .route("/api/plan-nodes/:id/entries", post(plan_routes::add_entry))
        .route("/api/plan-entries/:id", patch(plan_routes::edit_entry))
        .route(
            "/api/plan-entries/:id/retire",
            post(plan_routes::retire_entry),
        )
        .route("/api/plan-nodes/:id/basis", put(plan_routes::set_basis))
        .route(
            "/api/plan-nodes/:id/evidence",
            post(plan_routes::record_evidence),
        )
        .route("/api/plan-nodes/:id/attach", post(plan_routes::attach_node))
        .route(
            "/api/plan-nodes/:id/attach/:pty_id",
            delete(plan_routes::detach_node),
        )
        .route("/api/plan-nodes/:id/events", get(plan_routes::node_events))
        .route(
            "/api/plan-nodes/:id/dispatch",
            post(plan_routes::dispatch_node),
        )
        .route(
            "/api/plan-nodes/:id/integrate",
            post(plan_routes::integrate_node),
        )
        .route("/api/plan-workers/:pty_id", get(plan_routes::worker_status))
        .route(
            "/api/plan-workers/:pty_id/interrupt",
            post(plan_routes::interrupt_worker),
        )
}

fn dora_error(error: crate::dora::OutcomeError) -> ApiError {
    match error {
        crate::dora::OutcomeError::Invalid(message) => ApiError::BadRequest(message),
        crate::dora::OutcomeError::Storage(error) => ApiError::Db(error),
    }
}

async fn dora_metrics(
    State(state): State<Arc<AppState>>,
) -> ApiResult<Json<crate::dora::DoraMetrics>> {
    Ok(Json(crate::dora::metrics(&state.pool).await?))
}

async fn dora_deployments(
    State(state): State<Arc<AppState>>,
    Query(input): Query<crate::dora::DeploymentQuery>,
) -> ApiResult<Json<crate::dora::DeploymentPage>> {
    if let Some(repo) = &input.repo {
        validate_repo_name(repo)?;
    }
    Ok(Json(
        crate::dora::list_deployments(&state.pool, &input)
            .await
            .map_err(dora_error)?,
    ))
}

/// Record explicit production outcomes without interpreting CI failures.
async fn deployment_outcome(
    State(state): State<Arc<AppState>>,
    Path(id): Path<uuid::Uuid>,
    Json(input): Json<crate::dora::DeploymentOutcome>,
) -> ApiResult<Json<crate::dora::Deployment>> {
    crate::dora::update_outcome(&state.pool, id, &input)
        .await
        .map_err(dora_error)?
        .map(Json)
        .ok_or(ApiError::NotFound)
}

/// Portfolio measurements from durable Postgres evidence.
async fn tool_outcomes(
    State(state): State<Arc<AppState>>,
) -> ApiResult<Json<Vec<crate::metrics::ToolOutcome>>> {
    Ok(Json(crate::metrics::tool_outcomes(&state.pool).await?))
}

async fn portfolio_metrics(
    State(state): State<Arc<AppState>>,
) -> ApiResult<Json<crate::metrics::MetricsResponse>> {
    Ok(Json(crate::metrics::portfolio_metrics(&state.pool).await?))
}

/// Active and recently finished background jobs (startup backfills,
/// transcript catch-up) for the jobs panel.
async fn background_jobs(
    State(state): State<Arc<AppState>>,
) -> ApiResult<Json<crate::ingest::jobs::JobsResponse>> {
    Ok(Json(crate::ingest::jobs::list_jobs(&state.pool).await?))
}

// ─── error type ───────────────────────────────────────────────────────

#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    #[error("not found")]
    NotFound,
    #[error("bad request: {0}")]
    BadRequest(String),
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("unavailable: {0}")]
    Unavailable(String),
    #[error("internal: {0}")]
    Internal(#[from] anyhow::Error),
    #[error("db: {0}")]
    Db(#[from] sqlx::Error),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, msg) = match &self {
            ApiError::NotFound => (StatusCode::NOT_FOUND, "not found".to_string()),
            ApiError::BadRequest(m) => (StatusCode::BAD_REQUEST, m.clone()),
            ApiError::Conflict(m) => (StatusCode::CONFLICT, m.clone()),
            ApiError::Unavailable(m) => (StatusCode::SERVICE_UNAVAILABLE, m.clone()),
            ApiError::Internal(e) => {
                tracing::error!(%e, "internal error");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "internal error".to_string(),
                )
            }
            ApiError::Db(e) => {
                tracing::error!(%e, "db error");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "database error".to_string(),
                )
            }
            ApiError::Io(e) => {
                tracing::error!(%e, "io error");
                (StatusCode::INTERNAL_SERVER_ERROR, "io error".to_string())
            }
        };
        (status, Json(serde_json::json!({ "error": msg }))).into_response()
    }
}

pub(super) type ApiResult<T> = Result<T, ApiError>;

// ─── shared helpers ──────────────────────────────────────────────────

pub(super) fn repo_path(state: &AppState, name: &str) -> ApiResult<PathBuf> {
    validate_repo_name(name)?;
    let root = repos_root(state)?;
    let p = root.join(name);
    if !p.is_dir() {
        return Err(ApiError::NotFound);
    }
    Ok(p)
}

pub(super) fn validate_repo_name(name: &str) -> ApiResult<()> {
    if !crate::workspace::is_valid_repo_name(name) {
        return Err(ApiError::BadRequest("invalid repo name".into()));
    }
    Ok(())
}

pub(super) fn repos_root(state: &AppState) -> ApiResult<PathBuf> {
    Ok(state.repos_root.clone())
}
