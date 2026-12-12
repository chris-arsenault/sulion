//! REST endpoints for persistent Sulion notifications and autonomous
//! maintenance bot control/inspection.

use std::sync::Arc;

use axum::{
    extract::{Path, Query, State},
    routing::{get, post, put},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::node_proxy;
use super::routes::{ApiError, ApiResult};
use crate::maintenance::{self, MaintenanceStatusView};
use crate::node_protocol::NodeRequestKind;
use crate::node_runtime::ResourceRequest;
use crate::notifications::{self, ListNotificationsQuery, NotificationState, NotificationView};
use crate::worktree::DeleteWorkspaceOptions;
use crate::AppState;

pub(super) fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/notifications", get(list_notifications))
        .route(
            "/api/notifications/:id/state",
            post(update_notification_state),
        )
        .route("/api/notifications/:id/retry", post(retry_notification_bot))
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
    let mut updated = notifications::update_state(&state.pool, id, body.state)
        .await
        .map_err(ApiError::Internal)?
        .ok_or(ApiError::NotFound)?;

    if matches!(
        body.state,
        NotificationState::Resolved | NotificationState::Dismissed
    ) {
        if let Some(workspace_id) = updated.workspace_id {
            if try_cleanup_maintenance_workspace(&state, workspace_id).await {
                updated.workspace_id = None;
            }
        }
    }
    Ok(Json(updated))
}

#[derive(Serialize)]
struct RetryNotificationResponse {
    notification: NotificationView,
    retry_request: maintenance::retry::RetryRequestView,
    workspace_cleaned: bool,
}

async fn retry_notification_bot(
    State(state): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<RetryNotificationResponse>> {
    let existing = notifications::get(&state.pool, id)
        .await
        .map_err(ApiError::Internal)?
        .ok_or(ApiError::NotFound)?;
    let prior_workspace_id = existing.workspace_id;

    let (mut notification, retry_request) =
        maintenance::retry::queue_retry_for_notification(&state.pool, &existing)
            .await
            .map_err(|err| ApiError::BadRequest(err.to_string()))?;

    let mut workspace_cleaned = false;
    if let Some(workspace_id) = prior_workspace_id {
        if try_cleanup_maintenance_workspace(&state, workspace_id).await {
            notification.workspace_id = None;
            workspace_cleaned = true;
        }
    }

    Ok(Json(RetryNotificationResponse {
        notification,
        retry_request,
        workspace_cleaned,
    }))
}

/// Best-effort deletion of a preserved `sulion/maint*` worktree once its
/// notification is closed and no live PTY is attached. Never deletes human
/// workspaces and never fails the caller if the dev node is offline.
async fn try_cleanup_maintenance_workspace(state: &Arc<AppState>, workspace_id: Uuid) -> bool {
    let safe = match maintenance::retry::can_safely_cleanup_maintenance_workspace(
        &state.pool,
        workspace_id,
    )
    .await
    {
        Ok(safe) => safe,
        Err(err) => {
            tracing::warn!(%workspace_id, %err, "check maintenance workspace cleanup safety failed");
            return false;
        }
    };
    if !safe {
        return false;
    }

    let node_id = match node_proxy::workspace_node(state, workspace_id).await {
        Ok(id) => id,
        Err(err) => {
            tracing::debug!(%workspace_id, ?err, "skip immediate maintenance workspace cleanup; dev-node reaper will collect");
            return false;
        }
    };
    let payload = match serde_json::to_value((
        ResourceRequest { id: workspace_id },
        DeleteWorkspaceOptions {
            force: true,
            delete_branch: true,
        },
    )) {
        Ok(value) => value,
        Err(_) => return false,
    };
    match node_proxy::request(state, node_id, NodeRequestKind::WorkspaceDelete, payload).await {
        Ok(_) => true,
        Err(err) => {
            tracing::warn!(%workspace_id, ?err, "immediate maintenance workspace cleanup failed; dev-node reaper will retry");
            false
        }
    }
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
