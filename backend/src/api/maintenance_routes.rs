//! REST endpoints for persistent Sulion notifications and autonomous
//! maintenance bot control/inspection.

use std::sync::Arc;

use axum::{
    extract::{Path, Query, State},
    routing::{get, post, put},
    Json, Router,
};
use serde::Deserialize;
use uuid::Uuid;

use super::routes::{ApiError, ApiResult};
use crate::maintenance::{self, MaintenanceStatusView};
use crate::notifications::{self, ListNotificationsQuery, NotificationState, NotificationView};
use crate::AppState;

pub(super) fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/notifications", get(list_notifications))
        .route(
            "/api/notifications/:id/state",
            post(update_notification_state),
        )
        .route("/api/maintenance/status", get(maintenance_status))
        .route("/api/maintenance/repos/:repo/mute", put(set_repo_mute))
        .route(
            "/api/maintenance/rollouts/:id/status",
            post(update_rollout_status),
        )
}

async fn list_notifications(
    State(state): State<Arc<AppState>>,
    Query(query): Query<ListNotificationsQuery>,
) -> ApiResult<Json<Vec<NotificationView>>> {
    let rows = notifications::list(&state.pool, &query)
        .await
        .map_err(ApiError::Internal)?;
    Ok(Json(rows))
}

#[derive(Deserialize)]
struct UpdateNotificationStateReq {
    state: NotificationState,
}

async fn update_notification_state(
    State(state): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    Json(body): Json<UpdateNotificationStateReq>,
) -> ApiResult<Json<NotificationView>> {
    let updated = notifications::update_state(&state.pool, id, body.state)
        .await
        .map_err(ApiError::Internal)?
        .ok_or(ApiError::NotFound)?;
    Ok(Json(updated))
}

async fn maintenance_status(
    State(state): State<Arc<AppState>>,
) -> ApiResult<Json<MaintenanceStatusView>> {
    let view = maintenance::status(&state.pool)
        .await
        .map_err(ApiError::Internal)?;
    Ok(Json(view))
}

#[derive(Deserialize)]
struct SetRepoMuteReq {
    muted: bool,
    reason: Option<String>,
}

async fn set_repo_mute(
    State(state): State<Arc<AppState>>,
    Path(repo): Path<String>,
    Json(body): Json<SetRepoMuteReq>,
) -> ApiResult<Json<MaintenanceStatusView>> {
    let repo = repo.trim();
    if repo.is_empty() || repo.contains('/') || repo.contains("..") {
        return Err(ApiError::BadRequest("invalid repository name".into()));
    }
    maintenance::set_repo_mute(&state.pool, repo, body.muted, body.reason.as_deref())
        .await
        .map_err(ApiError::Internal)?;
    let view = maintenance::status(&state.pool)
        .await
        .map_err(ApiError::Internal)?;
    Ok(Json(view))
}

#[derive(Deserialize)]
struct UpdateRolloutStatusReq {
    status: String,
    reason: Option<String>,
}

async fn update_rollout_status(
    State(state): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    Json(body): Json<UpdateRolloutStatusReq>,
) -> ApiResult<Json<MaintenanceStatusView>> {
    let updated =
        maintenance::update_rollout_status(&state.pool, id, &body.status, body.reason.as_deref())
            .await
            .map_err(|err| ApiError::BadRequest(err.to_string()))?;
    if !updated {
        return Err(ApiError::NotFound);
    }
    let view = maintenance::status(&state.pool)
        .await
        .map_err(ApiError::Internal)?;
    Ok(Json(view))
}
