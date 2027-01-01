use super::{plans, ControlRequest, Pool, Uuid, Value};

pub(super) fn with_urls(mut node: Value) -> Value {
    if let Some(base) = crate::config::env_optional("SULION_PLAN_MCP_URL")
        .and_then(|s| url::Url::parse(&s).ok())
        .and_then(|url| url.join("/").ok())
    {
        plans::diagrams::add_node_urls(&mut node, &base);
    }
    node
}

pub(super) async fn dispatch(
    pool: &Pool,
    pty_id: Uuid,
    repo_name: &str,
    request: ControlRequest,
) -> anyhow::Result<Value> {
    match request {
        ControlRequest::PlanTree {
            node_id,
            include_closed,
        } => Ok(serde_json::to_value(
            plans::tree(pool, repo_name, node_id, include_closed).await?,
        )?),
        ControlRequest::PlanShow { node_id } => {
            let id = plans::resolve_node_id(pool, pty_id, node_id, repo_name).await?;
            Ok(with_urls(serde_json::to_value(
                plans::get_node(pool, id).await?,
            )?))
        }
        ControlRequest::PlanCurrent => Ok(with_urls(serde_json::to_value(
            plans::current_node_for_pty(pool, pty_id).await?,
        )?)),
        ControlRequest::PlanReady { root_id } => Ok(serde_json::to_value(
            plans::ready_nodes(pool, repo_name, root_id).await?,
        )?),
        ControlRequest::PlanQuestions { root_id } => Ok(serde_json::to_value(
            plans::open_questions(pool, repo_name, root_id).await?,
        )?),
        ControlRequest::PlanHistory { node_id } => {
            let id = plans::resolve_node_id(pool, pty_id, node_id, repo_name).await?;
            Ok(serde_json::to_value(plans::events(pool, id).await?)?)
        }
        ControlRequest::PlanLookup { query } => Ok(serde_json::to_value(
            plans::lookup_node(pool, Some(repo_name), &query).await?,
        )?),
        ControlRequest::PlanDiagramList => {
            let diagrams = plans::diagrams::list_repo(pool, repo_name).await?;
            Ok(serde_json::json!({
                "diagrams": diagrams
                    .iter()
                    .map(plans::diagrams::Diagram::result)
                    .collect::<Vec<_>>()
            }))
        }
        ControlRequest::PlanDiagramRegister { diagram } => {
            let registered = plans::diagrams::register(
                pool,
                repo_name,
                diagram.workspace_id,
                &diagram.room_id,
                &diagram.title,
            )
            .await?;
            Ok(serde_json::json!({ "diagram": registered.result() }))
        }
        other => anyhow::bail!("not a plan read request: {other:?}"),
    }
}
