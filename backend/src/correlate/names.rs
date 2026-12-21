//! Agent-chosen session focus and current task (`sulion name`).

use serde_json::Value;
use uuid::Uuid;

use super::ControlRequest;
use crate::db::Pool;

pub(super) async fn dispatch(
    pool: &Pool,
    pty_id: Uuid,
    control: ControlRequest,
) -> anyhow::Result<Value> {
    let names: Option<(Option<String>, Option<String>)> = match control {
        ControlRequest::SessionNameSet { name, focus } => {
            let cleaned = match name.as_deref().map(str::trim) {
                None | Some("") if focus => anyhow::bail!("--focus needs a name"),
                None | Some("") => None,
                Some(value) if value.chars().count() > 100 => {
                    anyhow::bail!("agent name must be 100 characters or fewer")
                }
                Some(value) => Some(value.to_string()),
            };
            // One statement, so concurrent names cannot both claim the focus.
            // Naming the focus again means the side task is over.
            sqlx::query_as(
                "UPDATE pty_sessions \
                 SET agent_label = CASE WHEN $3 OR $2::TEXT IS NULL THEN $2 \
                                        ELSE COALESCE(agent_label, $2) END, \
                     agent_task = CASE WHEN $3 OR agent_label IS NULL OR agent_label = $2 \
                                       THEN NULL ELSE $2 END \
                 WHERE id = $1 \
                 RETURNING agent_label, agent_task",
            )
            .bind(pty_id)
            .bind(cleaned.as_deref())
            .bind(focus)
            .fetch_optional(pool)
            .await?
        }
        ControlRequest::SessionNameGet => {
            sqlx::query_as("SELECT agent_label, agent_task FROM pty_sessions WHERE id = $1")
                .bind(pty_id)
                .fetch_optional(pool)
                .await?
        }
        _ => anyhow::bail!("invalid session name command"),
    };
    let (focus, task) = names.unwrap_or_default();
    Ok(serde_json::json!({ "agent_label": focus, "agent_task": task }))
}
