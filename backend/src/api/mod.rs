use std::sync::Arc;

use axum::{
    extract::State,
    http::StatusCode,
    middleware,
    routing::{get, post},
    Json, Router,
};
use serde::Serialize;

use crate::{db, AppState};

mod admin_routes;
mod app_state_routes;
mod brain_routes;
mod brain_ui_routes;
mod dev_servers;
mod file_content;
mod future_prompt_routes;
mod library_routes;
mod maintenance_routes;
mod meta_repo_routes;
mod model_switch_routes;
mod node_proxy;
mod plan_mcp;
mod plan_routes;
mod repo_lifecycle_routes;
mod repo_routes;
mod routes;
mod session_launch;
mod session_routes;
mod stats;
mod submitted_prompt_routes;
mod timeline_routes;
mod turn_stream_routes;
mod upload_routes;
mod workspace_routes;
mod ws;

pub use app_state_routes::AppStateCache;
pub use model_switch_routes::{
    enforce_once as enforce_model_switches_once, run_model_switch_enforcer,
};
#[cfg(feature = "integration-tests")]
pub use plan_mcp::test_plan_mcp_router;
pub use routes::ApiError;
#[cfg(feature = "integration-tests")]
pub use stats::sample_runtime_stats_once_for_tests;
pub use stats::{run_stats_sampler, sample_stats_once, StatsCache};
pub use ws::WsTicketStore;

pub fn router(state: Arc<AppState>) -> Router<Arc<AppState>> {
    let protected = Router::new()
        .route("/api/app-state", get(app_state_routes::app_state))
        .route("/api/ws-tickets", post(ws::issue_ticket))
        .merge(routes::router())
        .merge(brain_routes::router())
        .merge(brain_ui_routes::router())
        .merge(maintenance_routes::router())
        .merge(turn_stream_routes::router())
        .merge(upload_routes::router())
        .merge(crate::node_protocol::admin_router())
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            crate::auth::require_http_auth,
        ));

    Router::new()
        .route("/health", get(health))
        .route("/ws/sessions/:id", get(ws::attach))
        .merge(crate::node_protocol::public_router())
        .merge(plan_mcp::router(&state))
        .merge(protected)
}

#[derive(Serialize)]
struct Health {
    status: &'static str,
    db: &'static str,
    role: &'static str,
    development_node: &'static str,
}

async fn health(State(state): State<Arc<AppState>>) -> (StatusCode, Json<Health>) {
    // Every deployment is a control plane; standalone differs only in running
    // its node in-process, which shows up as a connected development node
    // rather than a different role.
    let role = "control-plane";
    let development_node = if state.node_control.active_connection_count().await > 0 {
        "connected"
    } else {
        "unavailable"
    };
    match db::ping(&state.pool).await {
        Ok(()) => (
            StatusCode::OK,
            Json(Health {
                status: "ok",
                db: "ok",
                role,
                development_node,
            }),
        ),
        Err(err) => {
            tracing::error!(error = %err, "db ping failed");
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(Health {
                    status: "degraded",
                    db: "unreachable",
                    role,
                    development_node,
                }),
            )
        }
    }
}
