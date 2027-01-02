//! Worker dispatch, inspection, interruption, and worktree integration hooks.
//!
//! `DispatchLink` mirrors `project::Link` so both standalone control planes
//! (`Local`) and split dev nodes (`Remote`) forward dispatch/integrate calls
//! through a single typed boundary. Milestone 3 fills in the local node/worktree
//! launch and Git merge implementations without changing any public signatures.

use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

mod prompt;

use prompt::{build_worker_assignment, build_worker_instructions, ensure_dispatchable};

use super::model::{
    DispatchNodeInput, DispatchResult, IntegrateNodeInput, IntegrateResult, NodeKind, NodeState,
    PlanActor, PlanNodeView, WorkerSessionView, WorkerStatusView,
};
use crate::correlate::ControlResponse;
use crate::db::Pool;
use crate::node_protocol::{NodeControl, NodeRequestKind};
use crate::node_runtime::{
    PlanIntegrateRequest, PlanIntegrateResponse, SessionCreateRequest, SessionInputRequest,
    SessionLaunch,
};

pub type DispatchCall = (DispatchRequest, oneshot::Sender<ControlResponse>);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DispatchRequest {
    pub tenant: String,
    pub pty_id: Option<Uuid>,
    pub repo_name: String,
    pub action: DispatchAction,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DispatchAction {
    Dispatch(DispatchNodeInput),
    Workers { root_id: Option<Uuid> },
    WorkerStatus { pty_id: Uuid },
    WorkerInterrupt { pty_id: Uuid },
    Integrate(IntegrateNodeInput),
}

#[derive(Clone, Default)]
pub enum DispatchLink {
    Local(Arc<NodeControl>),
    Remote(mpsc::Sender<DispatchCall>),
    #[default]
    Unavailable,
}

impl DispatchLink {
    pub async fn call(&self, pool: &Pool, request: DispatchRequest) -> ControlResponse {
        match self {
            Self::Local(control) => execute_local(pool, control, request).await.into(),
            Self::Remote(sender) => {
                let (reply, response) = oneshot::channel();
                if sender.try_send((request, reply)).is_ok() {
                    if let Ok(Ok(result)) =
                        tokio::time::timeout(Duration::from_secs(65), response).await
                    {
                        return result;
                    }
                }
                Err(anyhow::anyhow!("plan dispatch controller unavailable")).into()
            }
            Self::Unavailable => {
                Err(anyhow::anyhow!("plan dispatch controller unavailable")).into()
            }
        }
    }
}

pub async fn execute_local(
    pool: &Pool,
    control: &NodeControl,
    request: DispatchRequest,
) -> anyhow::Result<Value> {
    let actor = match request.pty_id {
        Some(pty_id) => PlanActor::for_pty(pool, pty_id).await?.0,
        None => PlanActor::user(),
    };
    crate::tenant::SCOPE
        .scope(request.tenant.clone(), async move {
            match request.action {
                DispatchAction::Dispatch(input) => {
                    let result = dispatch_node_local(
                        pool,
                        control,
                        &request.repo_name,
                        request.pty_id,
                        input,
                        &actor,
                    )
                    .await?;
                    Ok(serde_json::to_value(result)?)
                }
                DispatchAction::Workers { root_id } => {
                    let workers = list_workers(pool, &request.repo_name, root_id).await?;
                    Ok(serde_json::to_value(workers)?)
                }
                DispatchAction::WorkerStatus { pty_id } => {
                    let status = worker_status(pool, pty_id).await?;
                    Ok(serde_json::to_value(status)?)
                }
                DispatchAction::WorkerInterrupt { pty_id } => {
                    interrupt_worker_local(pool, control, pty_id).await?;
                    Ok(serde_json::json!({ "pty_id": pty_id, "interrupt_sent": true }))
                }
                DispatchAction::Integrate(input) => {
                    let result =
                        integrate_node_local(pool, control, &request.repo_name, input, &actor)
                            .await?;
                    Ok(serde_json::to_value(result)?)
                }
            }
        })
        .await
}

pub async fn dispatch_node(
    pool: &Pool,
    link: &DispatchLink,
    repo_name: &str,
    input: DispatchNodeInput,
    actor: &PlanActor,
) -> anyhow::Result<DispatchResult> {
    match link {
        DispatchLink::Local(control) => {
            dispatch_node_local(pool, control, repo_name, actor.pty_session_id, input, actor).await
        }
        DispatchLink::Remote(_) => {
            let response = link
                .call(
                    pool,
                    DispatchRequest {
                        tenant: crate::tenant::current(),
                        pty_id: actor.pty_session_id,
                        repo_name: repo_name.to_string(),
                        action: DispatchAction::Dispatch(input),
                    },
                )
                .await;
            decode_response(response)
        }
        DispatchLink::Unavailable => {
            anyhow::bail!("plan dispatch controller unavailable")
        }
    }
}

pub async fn list_workers(
    pool: &Pool,
    repo_name: &str,
    root_id: Option<Uuid>,
) -> anyhow::Result<Vec<WorkerSessionView>> {
    let scope = crate::tenant::current();
    if let Some(rid) = root_id {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS( \
                 SELECT 1 FROM visible_plan_nodes($3) \
                  WHERE id = $1 AND repo_name = $2 \
             )",
        )
        .bind(rid)
        .bind(repo_name)
        .bind(&scope)
        .fetch_one(pool)
        .await?;
        anyhow::ensure!(exists, "plan node not found in repo {repo_name}: {rid}");
    }

    Ok(sqlx::query_as(
        "WITH RECURSIVE scoped AS ( \
             SELECT n.id, ARRAY[n.id] AS id_path \
               FROM visible_plan_nodes($3) n \
              WHERE n.repo_name = $1 \
                AND ( \
                    ($2::uuid IS NULL AND n.parent_id IS NULL) \
                    OR ($2::uuid IS NOT NULL AND n.id = $2) \
                ) \
             UNION ALL \
             SELECT c.id, s.id_path || c.id \
               FROM visible_plan_nodes($3) c \
               JOIN scoped s ON c.parent_id = s.id \
              WHERE NOT (c.id = ANY(s.id_path)) \
         ) \
         SELECT p.id AS pty_id, \
                p.repo, \
                a.node_id, \
                n.title AS node_title, \
                COALESCE(o.project_role, n.assigned_role) AS role, \
                p.agent_runtime_agent AS agent, \
                p.state, \
                p.exit_code, \
                COALESCE(a.workspace_id, p.workspace_id) AS workspace_id, \
                w.branch_name, \
                p.created_at AS started_at, \
                p.ended_at, \
                COALESCE(p.current_session_uuid, a.agent_session_uuid) AS session_uuid \
           FROM plan_attachments a \
           JOIN scoped s ON s.id = a.node_id \
           JOIN plan_nodes n ON n.id = a.node_id \
           JOIN pty_sessions p ON p.id = a.pty_session_id \
           LEFT JOIN session_owners o ON o.id = p.id \
           LEFT JOIN workspaces w ON w.id = COALESCE(a.workspace_id, p.workspace_id) \
          WHERE a.claimed = TRUE \
            AND p.state <> 'deleted' \
            AND owner_visible(p.id, $3) \
          ORDER BY (p.state = 'live') DESC, p.created_at DESC \
          LIMIT 100",
    )
    .bind(repo_name)
    .bind(root_id)
    .bind(&scope)
    .fetch_all(pool)
    .await?)
}

pub async fn worker_status(pool: &Pool, pty_id: Uuid) -> anyhow::Result<WorkerStatusView> {
    let scope = crate::tenant::current();
    let session: WorkerSessionView = sqlx::query_as(
        "SELECT p.id AS pty_id, \
                p.repo, \
                a.node_id, \
                n.title AS node_title, \
                COALESCE(o.project_role, n.assigned_role) AS role, \
                p.agent_runtime_agent AS agent, \
                p.state, \
                p.exit_code, \
                COALESCE(a.workspace_id, p.workspace_id) AS workspace_id, \
                w.branch_name, \
                p.created_at AS started_at, \
                p.ended_at, \
                COALESCE(p.current_session_uuid, a.agent_session_uuid) AS session_uuid \
           FROM pty_sessions p \
           LEFT JOIN session_owners o ON o.id = p.id \
           LEFT JOIN LATERAL ( \
               SELECT node_id, workspace_id, agent_session_uuid \
                 FROM plan_attachments \
                WHERE pty_session_id = p.id AND claimed = TRUE \
                ORDER BY (detached_at IS NULL) DESC, attached_at DESC \
                LIMIT 1 \
           ) a ON TRUE \
           LEFT JOIN visible_plan_nodes($2) n ON n.id = a.node_id \
           LEFT JOIN workspaces w ON w.id = COALESCE(a.workspace_id, p.workspace_id) \
          WHERE p.id = $1 \
            AND owner_visible(p.id, $2) \
            AND (a.node_id IS NOT NULL OR o.project_role IS NOT NULL)",
    )
    .bind(pty_id)
    .bind(&scope)
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| anyhow::anyhow!("worker session not found: {pty_id}"))?;

    let activity: Option<Value> = if session.state == "live" {
        sqlx::query_scalar(
            "SELECT to_jsonb(a) FROM session_activity_state a WHERE a.pty_session_id = $1",
        )
        .bind(pty_id)
        .fetch_optional(pool)
        .await?
    } else {
        None
    };

    let operations: Vec<Value> = if let Some(session_uuid) = session.session_uuid {
        sqlx::query_scalar(
            "SELECT jsonb_build_object( \
                 'turn_id', op.turn_id, \
                 'operation_ord', op.operation_ord, \
                 'name', op.name, \
                 'operation_category', op.operation_category, \
                 'command', left(coalesce(op.input->>'cmd', op.input->>'command'), 1024), \
                 'is_pending', op.is_pending, \
                 'failed', (op.is_error OR op.result_is_error) \
             ) \
               FROM timeline_operations op \
               JOIN timeline_turns t USING (session_uuid, turn_id) \
              WHERE op.session_uuid = $1 \
              ORDER BY t.turn_ord DESC, op.operation_ord DESC \
              LIMIT 24",
        )
        .bind(session_uuid)
        .fetch_all(pool)
        .await?
    } else {
        Vec::new()
    };

    let latest_turn: Option<Value> = if let Some(session_uuid) = session.session_uuid {
        sqlx::query_scalar(
            "SELECT jsonb_build_object( \
                 'id', t.turn_id, \
                 'preview', t.preview, \
                 'updated_at', t.end_timestamp, \
                 'operations', t.operation_count \
             ) \
               FROM timeline_turns t \
              WHERE t.session_uuid = $1 \
              ORDER BY t.end_timestamp DESC \
              LIMIT 1",
        )
        .bind(session_uuid)
        .fetch_optional(pool)
        .await?
    } else {
        None
    };

    Ok(WorkerStatusView {
        session,
        activity,
        operations,
        latest_turn,
    })
}

pub async fn interrupt_worker(
    pool: &Pool,
    link: &DispatchLink,
    pty_id: Uuid,
    actor: &PlanActor,
    repo_name: &str,
) -> anyhow::Result<Value> {
    match link {
        DispatchLink::Local(control) => {
            interrupt_worker_local(pool, control, pty_id).await?;
            Ok(serde_json::json!({ "pty_id": pty_id, "interrupt_sent": true }))
        }
        DispatchLink::Remote(_) => {
            let response = link
                .call(
                    pool,
                    DispatchRequest {
                        tenant: crate::tenant::current(),
                        pty_id: actor.pty_session_id,
                        repo_name: repo_name.to_string(),
                        action: DispatchAction::WorkerInterrupt { pty_id },
                    },
                )
                .await;
            decode_response(response)
        }
        DispatchLink::Unavailable => {
            anyhow::bail!("plan dispatch controller unavailable")
        }
    }
}

pub async fn integrate_node(
    pool: &Pool,
    link: &DispatchLink,
    repo_name: &str,
    input: IntegrateNodeInput,
    actor: &PlanActor,
) -> anyhow::Result<IntegrateResult> {
    match link {
        DispatchLink::Local(control) => {
            integrate_node_local(pool, control, repo_name, input, actor).await
        }
        DispatchLink::Remote(_) => {
            let response = link
                .call(
                    pool,
                    DispatchRequest {
                        tenant: crate::tenant::current(),
                        pty_id: actor.pty_session_id,
                        repo_name: repo_name.to_string(),
                        action: DispatchAction::Integrate(input),
                    },
                )
                .await;
            decode_response(response)
        }
        DispatchLink::Unavailable => {
            anyhow::bail!("plan dispatch controller unavailable")
        }
    }
}

// ============================================================================
// Local worker dispatch, interruption, and worktree integration
// ============================================================================

async fn dispatch_node_local(
    pool: &Pool,
    control: &NodeControl,
    repo_name: &str,
    spawned_by_pty_id: Option<Uuid>,
    input: DispatchNodeInput,
    _actor: &PlanActor,
) -> anyhow::Result<DispatchResult> {
    let tenant = crate::tenant::current();
    anyhow::ensure!(
        tenant != "*",
        "dispatching a worker requires a concrete tenant scope"
    );

    let node = super::nodes::get_node(pool, input.node_id).await?;
    anyhow::ensure!(
        node.repo_name == repo_name,
        "plan node {} belongs to repo '{}', not '{repo_name}'",
        node.id,
        node.repo_name
    );
    ensure_dispatchable(&node)?;

    let role = match super::validate_optional_role(input.role.as_deref())? {
        Some(role) => Some(role),
        None => node.assigned_role.clone(),
    };
    let instructions = build_worker_instructions(&node, input.instructions.as_deref());
    let delivered_siblings = load_delivered_capability_tasks(pool, &node).await?;
    let assignment = build_worker_assignment(&node, &delivered_siblings);

    let target_node = control.first_available_node().await?;
    let session_id = Uuid::new_v4();
    let allocated_workspace_id = Uuid::new_v4();

    sqlx::query("INSERT INTO session_owners(id, tenant_id, project_role) VALUES ($1, $2, $3)")
        .bind(session_id)
        .bind(&tenant)
        .bind(role.as_deref())
        .execute(pool)
        .await?;

    let session_req = SessionCreateRequest {
        session_id,
        allocated_workspace_id,
        existing_workspace_id: None,
        repo: repo_name.to_string(),
        working_dir: None,
        workspace_mode: "isolated".to_string(),
        cols: 120,
        rows: 32,
        launch: SessionLaunch::PlanWorker {
            node_id: node.id,
            agent: input.agent,
            role: role.clone().unwrap_or_default(),
            instructions,
            assignment,
        },
        plan_node_id: Some(node.id),
        spawned_by_pty_id,
        meta_repo: None,
        additional_repos: vec![],
    };

    let created = control
        .request(
            target_node,
            NodeRequestKind::SessionCreate,
            serde_json::to_value(session_req)?,
        )
        .await;
    let value = match created {
        Ok(value) => value,
        Err(err) => {
            let _ = sqlx::query("DELETE FROM session_owners WHERE id = $1")
                .bind(session_id)
                .execute(pool)
                .await;
            return Err(err.into());
        }
    };
    let meta: crate::pty::PtyMetadata = serde_json::from_value(value)?;
    let workspace_id = meta
        .workspace
        .as_ref()
        .map(|ws| ws.id)
        .unwrap_or(allocated_workspace_id);
    let branch_name = meta
        .workspace
        .as_ref()
        .and_then(|ws| ws.branch_name.clone())
        .unwrap_or_default();

    Ok(DispatchResult {
        pty_id: meta.id,
        workspace_id,
        branch_name,
        node_id: node.id,
        agent: input.agent,
        role,
    })
}

async fn interrupt_worker_local(
    pool: &Pool,
    control: &NodeControl,
    pty_id: Uuid,
) -> anyhow::Result<()> {
    let scope = crate::tenant::current();
    let row: Option<(Option<Uuid>,)> = sqlx::query_as(
        "SELECT p.node_id \
           FROM pty_sessions p \
           JOIN plan_attachments a \
             ON a.pty_session_id = p.id \
            AND a.claimed = TRUE \
          WHERE p.id = $1 \
            AND p.state = 'live' \
            AND owner_visible(p.id, $2) \
          LIMIT 1",
    )
    .bind(pty_id)
    .bind(&scope)
    .fetch_optional(pool)
    .await?;
    let (node_id,) =
        row.ok_or_else(|| anyhow::anyhow!("live worker session not found: {pty_id}"))?;
    let target_node = match node_id {
        Some(id) => id,
        None => control.first_available_node().await?,
    };

    // Non-interactive print/exec workers run in the foreground; Ctrl-C interrupts them.
    let input = SessionInputRequest::from_bytes(pty_id, b"\x03");
    control
        .request(
            target_node,
            NodeRequestKind::SessionInput,
            serde_json::to_value(input)?,
        )
        .await?;
    Ok(())
}

async fn integrate_node_local(
    pool: &Pool,
    control: &NodeControl,
    repo_name: &str,
    input: IntegrateNodeInput,
    actor: &PlanActor,
) -> anyhow::Result<IntegrateResult> {
    super::validate_actor(actor)?;
    let note = super::clean_note(input.note.as_deref())?;

    let node = super::nodes::get_node(pool, input.node_id).await?;
    anyhow::ensure!(
        node.repo_name == repo_name,
        "plan node {} belongs to repo '{}', not '{repo_name}'",
        node.id,
        node.repo_name
    );
    anyhow::ensure!(
        node.kind == NodeKind::Task,
        "only task nodes can be integrated; node {} is a {}",
        node.id,
        node.kind
    );

    let ws: Option<(Uuid, Option<Uuid>)> = sqlx::query_as(
        "SELECT id, node_id \
           FROM workspaces \
          WHERE plan_node_id = $1 \
            AND repo_name = $2 \
            AND kind = 'worktree' \
            AND state <> 'deleted' \
          ORDER BY created_at DESC \
          LIMIT 1",
    )
    .bind(input.node_id)
    .bind(repo_name)
    .fetch_optional(pool)
    .await?;
    let (workspace_id, workspace_node_id) = ws.ok_or_else(|| {
        anyhow::anyhow!(
            "no active plan-managed worktree found for node {}",
            input.node_id
        )
    })?;

    let live_pty: Option<Uuid> = sqlx::query_scalar(
        "SELECT id \
           FROM pty_sessions \
          WHERE workspace_id = $1 AND state = 'live' \
          LIMIT 1",
    )
    .bind(workspace_id)
    .fetch_optional(pool)
    .await?;
    if let Some(live_id) = live_pty {
        anyhow::bail!(
            "cannot integrate node {}: worker PTY {live_id} is still live in worktree {workspace_id}; wait for it to exit or interrupt it first",
            input.node_id
        );
    }

    let target_node = match workspace_node_id {
        Some(id) => id,
        None => control.first_available_node().await?,
    };
    let req = PlanIntegrateRequest {
        repo_name: repo_name.to_string(),
        workspace_id,
    };
    let response = control
        .request(
            target_node,
            NodeRequestKind::WorkspaceIntegrate,
            serde_json::to_value(req)?,
        )
        .await?;
    let integrated: PlanIntegrateResponse = serde_json::from_value(response)?;

    let mut tx = pool.begin().await?;
    let locked = super::lock_visible_node(&mut tx, input.node_id).await?;
    let prev_state = NodeState::parse(&locked.state)?;
    let new_revision = if prev_state != NodeState::Done {
        sqlx::query_scalar(
            "UPDATE plan_nodes \
                SET state = 'done', \
                    completed_at = COALESCE(completed_at, NOW()), \
                    blocked_reason = NULL, \
                    revision = revision + 1, \
                    updated_at = NOW() \
              WHERE id = $1 \
              RETURNING revision",
        )
        .bind(input.node_id)
        .fetch_one(&mut *tx)
        .await?
    } else {
        super::bump_node_revision(&mut tx, input.node_id).await?
    };

    super::insert_event(
        &mut tx,
        input.node_id,
        "plan_integrated",
        actor,
        (prev_state != NodeState::Done).then(|| prev_state.as_str()),
        Some("done"),
        note.as_deref(),
        None,
        None,
        Some(new_revision),
        Some(serde_json::json!({
            "workspace_id": workspace_id,
            "merged_branch": integrated.merged_branch,
            "target_branch": integrated.target_branch,
            "merge_commit": integrated.merge_commit,
            "workspace_deleted": integrated.workspace_deleted,
        })),
    )
    .await?;
    tx.commit().await?;

    Ok(IntegrateResult {
        node_id: input.node_id,
        merged_branch: integrated.merged_branch,
        target_branch: integrated.target_branch,
        merge_commit: integrated.merge_commit,
        workspace_deleted: integrated.workspace_deleted,
        node_state: NodeState::Done,
    })
}

async fn load_delivered_capability_tasks(
    pool: &Pool,
    node: &PlanNodeView,
) -> anyhow::Result<Vec<String>> {
    let Some(cap) = node
        .ancestors
        .iter()
        .rev()
        .find(|anc| anc.kind == NodeKind::Capability)
    else {
        return Ok(Vec::new());
    };
    Ok(sqlx::query_scalar(
        "SELECT title \
           FROM visible_plan_nodes($3) \
          WHERE parent_id = $1 \
            AND id <> $2 \
            AND kind = 'task' \
            AND state = 'done' \
          ORDER BY COALESCE(completed_at, updated_at) DESC, id ASC \
          LIMIT 10",
    )
    .bind(cap.id)
    .bind(node.id)
    .bind(crate::tenant::current())
    .fetch_all(pool)
    .await?)
}

fn decode_response<T: serde::de::DeserializeOwned>(response: ControlResponse) -> anyhow::Result<T> {
    if !response.ok {
        anyhow::bail!(
            "{}",
            response
                .error
                .unwrap_or_else(|| "plan dispatch controller request failed".to_string())
        );
    }
    let data = response
        .data
        .ok_or_else(|| anyhow::anyhow!("plan dispatch controller returned no data"))?;
    Ok(serde_json::from_value(data)?)
}
