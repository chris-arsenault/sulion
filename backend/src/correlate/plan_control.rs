use super::{plan_reads, plans, ControlRequest, CorrelateContext, Pool, Uuid, Value};

pub(super) async fn dispatch(
    ctx: &CorrelateContext,
    pty_id: Uuid,
    repo_name: &str,
    actor: &plans::PlanActor,
    request: ControlRequest,
) -> anyhow::Result<Value> {
    let pool = &ctx.pool;
    match request {
        ControlRequest::PlanCreateNode { mut input } => {
            input.repo_name = repo_name.to_string();
            let view = plans::create_node(pool, input, actor).await?;
            Ok(plan_reads::with_urls(serde_json::to_value(view)?))
        }
        ControlRequest::PlanEditNode { node_id, input } => {
            let id = plans::resolve_node_id(pool, pty_id, node_id, repo_name).await?;
            let view = plans::edit_node(pool, id, input, actor).await?;
            Ok(plan_reads::with_urls(serde_json::to_value(view)?))
        }
        ControlRequest::PlanMoveNode { node_id, input } => {
            let id = plans::resolve_node_id(pool, pty_id, Some(node_id), repo_name).await?;
            let view = plans::move_node(pool, id, input, actor).await?;
            Ok(plan_reads::with_urls(serde_json::to_value(view)?))
        }
        ControlRequest::PlanAddDependency {
            node_id,
            depends_on_id,
        } => {
            let id = plans::resolve_node_id(pool, pty_id, Some(node_id), repo_name).await?;
            let dep = plans::resolve_node_id(pool, pty_id, Some(depends_on_id), repo_name).await?;
            let view = plans::add_dependency(pool, id, dep, actor).await?;
            Ok(plan_reads::with_urls(serde_json::to_value(view)?))
        }
        ControlRequest::PlanRemoveDependency {
            node_id,
            depends_on_id,
        } => {
            let id = plans::resolve_node_id(pool, pty_id, Some(node_id), repo_name).await?;
            let view = plans::remove_dependency(pool, id, depends_on_id, actor).await?;
            Ok(plan_reads::with_urls(serde_json::to_value(view)?))
        }
        ControlRequest::PlanAddEntry { node_id, input } => {
            let id = plans::resolve_node_id(pool, pty_id, node_id, repo_name).await?;
            let entry = plans::add_entry(pool, id, input, actor).await?;
            Ok(serde_json::to_value(entry)?)
        }
        ControlRequest::PlanEditEntry { entry_id, input } => {
            verify_entry_repo(pool, entry_id, repo_name).await?;
            let entry = plans::edit_entry(pool, entry_id, input, actor).await?;
            Ok(serde_json::to_value(entry)?)
        }
        ControlRequest::PlanRetireEntry {
            entry_id,
            superseded_by,
        } => {
            verify_entry_repo(pool, entry_id, repo_name).await?;
            let entry = plans::retire_entry(pool, entry_id, superseded_by, actor).await?;
            Ok(serde_json::to_value(entry)?)
        }
        ControlRequest::PlanSetBasis { node_id, entry_ids } => {
            let id = plans::resolve_node_id(pool, pty_id, Some(node_id), repo_name).await?;
            let view = plans::set_basis(pool, id, entry_ids, actor).await?;
            Ok(plan_reads::with_urls(serde_json::to_value(view)?))
        }
        ControlRequest::PlanRecordEvidence { node_id, input } => {
            let id = plans::resolve_node_id(pool, pty_id, node_id, repo_name).await?;
            let ev = plans::record_evidence(pool, id, input, actor).await?;
            Ok(serde_json::to_value(ev)?)
        }
        ControlRequest::PlanPatch { input } => {
            let result = plans::apply_patch(pool, repo_name, input, actor).await?;
            Ok(serde_json::to_value(result)?)
        }
        other => dispatch_context_and_workers(ctx, pty_id, repo_name, actor, other).await,
    }
}

async fn dispatch_context_and_workers(
    ctx: &CorrelateContext,
    pty_id: Uuid,
    repo_name: &str,
    actor: &plans::PlanActor,
    request: ControlRequest,
) -> anyhow::Result<Value> {
    let pool = &ctx.pool;
    match request {
        ControlRequest::PlanAttach { node_id } => {
            let id = plans::resolve_node_id(pool, pty_id, Some(node_id), repo_name).await?;
            let view = plans::attach(pool, id, pty_id, actor).await?;
            Ok(plan_reads::with_urls(serde_json::to_value(view)?))
        }
        ControlRequest::PlanDetach { node_id } => {
            let target = match node_id {
                Some(id) => Some(plans::resolve_node_id(pool, pty_id, Some(id), repo_name).await?),
                None => None,
            };
            let view = plans::detach(pool, target, pty_id, actor).await?;
            Ok(plan_reads::with_urls(serde_json::to_value(view)?))
        }
        ControlRequest::PlanDiagramAttach {
            node_id,
            workspace_id,
            object_id,
        } => {
            let id = plans::resolve_node_id(pool, pty_id, node_id, repo_name).await?;
            let view =
                plans::diagrams::attach_to_node(pool, id, workspace_id, &object_id, actor).await?;
            Ok(plan_reads::with_urls(serde_json::to_value(view)?))
        }
        ControlRequest::PlanDiagramDetach {
            node_id,
            workspace_id,
            object_id,
        } => {
            let id = plans::resolve_node_id(pool, pty_id, node_id, repo_name).await?;
            let view = plans::diagrams::detach_from_node(
                pool,
                id,
                workspace_id,
                object_id.as_deref(),
                actor,
            )
            .await?;
            Ok(plan_reads::with_urls(serde_json::to_value(view)?))
        }
        ControlRequest::PlanDispatch { input } => {
            let _ = plans::resolve_node_id(pool, pty_id, Some(input.node_id), repo_name).await?;
            let res = plans::dispatch::dispatch_node(pool, &ctx.dispatch, repo_name, input, actor)
                .await?;
            Ok(serde_json::to_value(res)?)
        }
        ControlRequest::PlanWorkers { root_id } => {
            let workers = plans::dispatch::list_workers(pool, repo_name, root_id).await?;
            Ok(serde_json::to_value(workers)?)
        }
        ControlRequest::PlanWorkerStatus { pty_id } => {
            let status = plans::dispatch::worker_status(pool, pty_id).await?;
            Ok(serde_json::to_value(status)?)
        }
        ControlRequest::PlanWorkerInterrupt { pty_id } => {
            plans::dispatch::interrupt_worker(pool, &ctx.dispatch, pty_id, actor, repo_name).await
        }
        ControlRequest::PlanIntegrate { input } => {
            let _ = plans::resolve_node_id(pool, pty_id, Some(input.node_id), repo_name).await?;
            let res = plans::dispatch::integrate_node(pool, &ctx.dispatch, repo_name, input, actor)
                .await?;
            Ok(serde_json::to_value(res)?)
        }
        other => anyhow::bail!("not a plan control request: {other:?}"),
    }
}

async fn verify_entry_repo(pool: &Pool, entry_id: Uuid, repo_name: &str) -> anyhow::Result<()> {
    let actual: Option<String> = sqlx::query_scalar(
        "SELECT n.repo_name \
           FROM plan_entries e \
           JOIN visible_plan_nodes($2) n ON n.id = e.node_id \
          WHERE e.id = $1",
    )
    .bind(entry_id)
    .bind(crate::tenant::current())
    .fetch_optional(pool)
    .await?;
    let actual = actual.ok_or_else(|| anyhow::anyhow!("plan entry not found: {entry_id}"))?;
    anyhow::ensure!(
        actual == repo_name,
        "plan entry {entry_id} does not belong to current repo '{repo_name}'"
    );
    Ok(())
}
