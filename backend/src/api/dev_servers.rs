//! The browser can inspect and control personal PTY servers. Only the
//! originating toolset can supply a launch command or a listening port.
use std::sync::Arc;

use axum::{extract::State, Json};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use super::node_proxy;
use super::routes::{ApiError, ApiResult};
use crate::{node_protocol::NodeRequestKind, AppState};

#[derive(Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Command {
    List,
    Stop { id: String, pty: Uuid },
    Restart { id: String, pty: Uuid },
    Logs { id: String, pty: Uuid },
    Unregister { id: String, pty: Uuid },
}

pub(super) async fn control(
    State(state): State<Arc<AppState>>,
    Json(command): Json<Command>,
) -> ApiResult<Json<Value>> {
    if let Command::Stop { pty, .. }
    | Command::Restart { pty, .. }
    | Command::Unregister { pty, .. }
    | Command::Logs { pty, .. } = &command
    {
        let allowed: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM pty_sessions WHERE id = $1 AND state <> 'deleted' AND owner_visible(id, 'personal'))",
        )
        .bind(pty)
        .fetch_one(&state.pool)
        .await?;
        if !allowed {
            return Err(ApiError::NotFound);
        }
    }
    let node = node_proxy::default_node(&state).await?;
    let request = serde_json::to_value(command).map_err(anyhow::Error::from)?;
    let mut response =
        node_proxy::request(&state, node, NodeRequestKind::DevServers, request).await?;
    if let Some(rows) = response.get_mut("servers").and_then(Value::as_array_mut) {
        let owner = |row: &Value| row["pty"].as_str()?.parse::<Uuid>().ok();
        let owners = rows.iter().filter_map(owner).collect::<Vec<_>>();
        let visible: Vec<Uuid> = sqlx::query_scalar(
            "SELECT id FROM pty_sessions WHERE id = ANY($1) AND state <> 'deleted' AND owner_visible(id, 'personal')",
        )
        .bind(owners)
        .fetch_all(&state.pool)
        .await?;
        rows.retain(|row| owner(row).is_some_and(|id| visible.contains(&id)));
    }
    Ok(Json(response))
}
