//! One assignment per normal controller-created session. The caller owns scheduling.
use crate::{
    correlate::{self, ControlResponse},
    db::Pool,
    node_protocol::{NodeControl, NodeRequestKind},
    node_runtime::{SessionCreateRequest, SessionInputRequest, SessionLaunch},
};
use anyhow::{ensure, Context};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{ffi::OsString, sync::Arc, time::Duration};
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Harness {
    Claude,
    Codex,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Assignment {
    pub agent: Harness,
    pub role: String,
    pub instructions: String,
    pub assignment: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Request {
    tenant: Option<String>,
    pty_id: Option<Uuid>,
    action: Action,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Action {
    Launch {
        repo: String,
        assignment: Assignment,
    },
    Status(Uuid),
    Messages {
        repo: String,
        after: Option<i64>,
    },
    Interrupt(Uuid),
}

pub type Call = (Request, oneshot::Sender<ControlResponse>);

#[derive(Clone)]
pub enum Link {
    Local(Arc<NodeControl>),
    Remote(mpsc::Sender<Call>),
    Unavailable,
}

impl Link {
    pub(crate) async fn call(&self, pool: &Pool, request: Request) -> ControlResponse {
        match self {
            Self::Local(control) => return dispatch(pool, control, request).await.into(),
            Self::Remote(sender) => {
                let (reply, response) = oneshot::channel();
                if sender.try_send((request, reply)).is_ok() {
                    if let Ok(Ok(result)) =
                        tokio::time::timeout(Duration::from_secs(65), response).await
                    {
                        return result;
                    }
                }
            }
            Self::Unavailable => {}
        }
        Err(anyhow::anyhow!("project controller unavailable")).into()
    }
}

pub(crate) async fn dispatch(
    pool: &Pool,
    control: &NodeControl,
    request: Request,
) -> anyhow::Result<Value> {
    let tenant =
        crate::tenant::resolve(pool, request.pty_id, None, request.tenant.as_deref()).await?;
    if matches!(request.action, Action::Launch { .. } | Action::Interrupt(_)) {
        ensure!(tenant == "testament", "expected a project tenant");
    }
    match request.action {
        Action::Launch { repo, assignment } => {
            ensure!(
                [&repo, &assignment.role, &assignment.instructions, &assignment.assignment]
                    .iter().all(|s| !s.trim().is_empty()),
                "repo, role, instructions and assignment are required"
            );
            let node = control.first_available_node().await?;
            let id = Uuid::new_v4();
            sqlx::query("INSERT INTO session_owners(id, tenant_id, project_role) VALUES ($1,$2,$3)")
                .bind(id)
                .bind(&tenant)
                .bind(assignment.role.trim())
                .execute(pool)
                .await?;
            let session = SessionCreateRequest {
                session_id: id,
                allocated_workspace_id: Uuid::new_v4(),
                existing_workspace_id: None,
                repo,
                working_dir: None,
                workspace_mode: "main".into(),
                cols: 120,
                rows: 32,
                launch: SessionLaunch::Project { assignment: Box::new(assignment) },
                meta_repo: None,
                additional_repos: vec![],
            };
            control.request(node, NodeRequestKind::SessionCreate, serde_json::to_value(session)?)
                .await?;
            Ok(json!({"id":id}))
        }
        Action::Messages { repo, after } => {
            crate::message::list(pool, &tenant, &repo, None, after).await
        }
        Action::Status(id) => {
            sqlx::query_scalar(
                "SELECT jsonb_build_object(
                'id', p.id, 'repo', p.repo, 'role', o.project_role, 'agent', p.agent_runtime_agent,
                'state', p.state, 'exit_code', p.exit_code, 'started_at', p.created_at,
                'ended_at', p.ended_at, 'session_uuid', p.current_session_uuid, 'activity', to_jsonb(a),
                'latest_turn', (SELECT jsonb_build_object('id', t.turn_id, 'preview', t.preview,
                    'updated_at', t.end_timestamp, 'operations', t.operation_count)
                    FROM timeline_turns t JOIN claude_sessions s USING(session_uuid)
                    WHERE t.session_uuid=p.current_session_uuid AND s.owner_id=o.id
                    ORDER BY t.end_timestamp DESC LIMIT 1))
                FROM pty_sessions p JOIN session_owners o ON o.id=p.id
                LEFT JOIN session_activity_state a ON a.pty_session_id=p.id
                WHERE p.id=$1 AND owner_visible(p.id,$2) AND o.project_role IS NOT NULL",
            )
            .bind(id)
            .bind(tenant)
            .fetch_optional(pool)
            .await?
            .context("unknown project session")
        }
        Action::Interrupt(id) => {
            let node = sqlx::query_scalar(
                "SELECT node_id FROM pty_sessions p JOIN session_owners o ON o.id=p.id
                WHERE p.id=$1 AND owner_visible(p.id,$2) AND o.project_role IS NOT NULL AND p.state='live'",
            )
            .bind(id)
            .bind(tenant)
            .fetch_optional(pool)
            .await?
            .context("unknown live project session")?;
            // Print/exec processes run in the foreground. Escape only works in a TUI.
            let input = SessionInputRequest::from_bytes(id, b"\x03");
            control.request(node, NodeRequestKind::SessionInput, serde_json::to_value(input)?)
                .await?;
            Ok(json!({"id":id, "interrupt_sent":true}))
        }
    }
}

pub async fn cli(args: &[OsString]) -> anyhow::Result<i32> {
    let mut args: Vec<_> = args
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let tenant = crate::tenant::take_scope(&mut args)?;
    let action = match args.as_slice() {
        [op, repo] if op == "launch" => Action::Launch {
            repo: repo.clone(),
            assignment: serde_json::from_reader(std::io::stdin().lock())?,
        },
        [op, repo, rest @ ..] if op == "messages" => Action::Messages {
            repo: repo.clone(),
            after: crate::message::after(rest)?,
        },
        [op, id] if op == "status" => Action::Status(id.parse()?),
        [op, id] if op == "interrupt" => Action::Interrupt(id.parse()?),
        _ => {
            println!("sulion project --tenant testament launch REPO  (stdin JSON with agent [claude|codex], role, instructions, assignment)
sulion project --tenant testament status|interrupt PTY_UUID
sulion project --tenant testament messages REPO [--after ID]");
            return Ok(
                if args.is_empty() || matches!(args[0].as_str(), "help" | "--help") {
                    0
                } else {
                    2
                },
            );
        }
    };
    let project = Request {
        tenant,
        pty_id: std::env::var("SULION_PTY_ID")
            .ok()
            .map(|id| id.parse())
            .transpose()?,
        action,
    };
    let reply = correlate::send_payload(
        &correlate::socket_path(),
        &json!({ "project":project }),
        Duration::from_secs(70),
    )
    .await?;
    if let Some(error) = reply.error {
        anyhow::bail!("{error}");
    }
    println!("{}", reply.data.unwrap_or(Value::Null));
    Ok(0)
}
