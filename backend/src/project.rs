//! One assignment per normal controller-created session. The caller owns scheduling.
mod vision;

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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phase_id: Option<Uuid>,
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
    List(String),
    Velocity(String),
    VelocityWindow {
        repo: String,
        hours: i32,
    },
    Vision {
        repo: String,
        command: vision::Command,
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
                [
                    &repo,
                    &assignment.role,
                    &assignment.instructions,
                    &assignment.assignment
                ]
                .iter()
                .all(|s| !s.trim().is_empty()),
                "repo, role, instructions and assignment are required"
            );
            let node = control.first_available_node().await?;
            let id = Uuid::new_v4();
            sqlx::query(
                "INSERT INTO session_owners(id, tenant_id, project_role) VALUES ($1,$2,$3)",
            )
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
                launch: SessionLaunch::Project {
                    assignment: Box::new(assignment),
                },
                meta_repo: None,
                additional_repos: vec![],
            };
            control
                .request(
                    node,
                    NodeRequestKind::SessionCreate,
                    serde_json::to_value(session)?,
                )
                .await?;
            Ok(json!({"id":id}))
        }
        Action::Messages { repo, after } => {
            crate::message::list(pool, &tenant, &repo, None, after).await
        }
        Action::Vision { repo, command } => {
            vision::dispatch(pool, &tenant, request.pty_id, &repo, command).await
        }
        Action::List(repo) => snapshot(pool, &tenant, &repo, LIST, None).await,
        Action::Velocity(repo) => snapshot(pool, &tenant, &repo, VELOCITY, None).await,
        Action::VelocityWindow { repo, hours } => {
            ensure!(hours > 0, "hours must be positive");
            snapshot(pool, &tenant, &repo, VELOCITY, Some(hours)).await
        }
        Action::Status(id) => sqlx::query_scalar(
            "SELECT jsonb_build_object(
                'id', p.id, 'repo', p.repo, 'role', o.project_role, 'agent', p.agent_runtime_agent,
                'state', p.state, 'exit_code', p.exit_code, 'started_at', p.created_at,
                'ended_at', p.ended_at, 'session_uuid', p.current_session_uuid,
                'phase_id', pa.phase_id, 'activity', CASE WHEN p.state='live' THEN to_jsonb(a) END,
                'operations', (SELECT coalesce(jsonb_agg(recent),'[]') FROM (
                    SELECT op.turn_id, op.operation_ord, op.name, op.operation_category,
                        left(coalesce(op.input->>'cmd',op.input->>'command'),1024) AS command,
                        op.is_pending, (op.is_error OR op.result_is_error) AS failed
                    FROM timeline_operations op JOIN claude_sessions s USING(session_uuid)
                    JOIN timeline_turns t USING(session_uuid, turn_id)
                    WHERE op.session_uuid=p.current_session_uuid AND s.owner_id=o.id
                    ORDER BY t.turn_ord DESC, op.operation_ord DESC LIMIT 24
                ) recent),
                'latest_turn', (SELECT jsonb_build_object('id', t.turn_id, 'preview', t.preview,
                    'updated_at', t.end_timestamp, 'operations', t.operation_count)
                    FROM timeline_turns t JOIN claude_sessions s USING(session_uuid)
                    WHERE t.session_uuid=p.current_session_uuid AND s.owner_id=o.id
                    ORDER BY t.end_timestamp DESC LIMIT 1))
                FROM pty_sessions p JOIN session_owners o ON o.id=p.id
                LEFT JOIN plan_attachments pa ON pa.pty_session_id=p.id AND pa.phase_id IS NOT NULL
                LEFT JOIN session_activity_state a ON a.pty_session_id=p.id
                WHERE p.id=$1 AND owner_visible(p.id,$2) AND o.project_role IS NOT NULL",
        )
        .bind(id)
        .bind(tenant)
        .fetch_optional(pool)
        .await?
        .context("unknown project session"),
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
            control
                .request(
                    node,
                    NodeRequestKind::SessionInput,
                    serde_json::to_value(input)?,
                )
                .await?;
            Ok(json!({"id":id, "interrupt_sent":true}))
        }
    }
}

const LIST: &str = "SELECT jsonb_build_object(
    'sessions', coalesce((SELECT jsonb_agg(r ORDER BY started_at DESC) FROM recent r),'[]'),
    'assignments', coalesce((SELECT jsonb_agg(a ORDER BY updated_at, position) FROM assignments a),'[]')
)";

// Charge every attempt to its role. Only the last attempt can earn the
// completion, even if a phase was reassigned to another role.
const VELOCITY: &str = ", attempts AS (
    SELECT role, phase_id, state, ended_at, greatest(started_at,now()-make_interval(hours => $3)) AS started_at,
           row_number() OVER (PARTITION BY phase_id ORDER BY started_at DESC, id DESC) AS attempt
      FROM recent WHERE phase_id IS NOT NULL
), work AS (
    SELECT a.role, sum(extract(epoch FROM a.ended_at - a.started_at)) AS seconds,
           count(*) FILTER (WHERE a.attempt=1 AND f.status='completed') AS done
      FROM attempts a JOIN plan_phases f ON f.id=a.phase_id
      JOIN visible_plans($2) p ON p.id=f.plan_id
     WHERE p.repo_name=$1 AND a.state<>'live' AND a.ended_at IS NOT NULL
     GROUP BY a.role
), elapsed AS (
    SELECT role, sum(extract(epoch FROM
           least(ended_at,now()) - greatest(started_at,now()-make_interval(hours => $3)))) AS seconds
      FROM recent WHERE $3::integer IS NOT NULL GROUP BY role
), ready AS (
    SELECT role, count(*) AS pending FROM assignments WHERE status='pending' GROUP BY role
)
SELECT coalesce(jsonb_object_agg(role, jsonb_build_object(
    'completed', coalesce(done,0), 'busy_seconds', coalesce(round(work.seconds,3),0),
    'completed_per_busy_hour', round(3600.0*done/nullif(work.seconds,0),2),
    'ready', coalesce(pending,0)
) || CASE WHEN $3::integer IS NULL THEN '{}'::jsonb ELSE
    jsonb_build_object('session_seconds', coalesce(round(elapsed.seconds,3),0)) END
), '{}') FROM work FULL JOIN ready USING (role) FULL JOIN elapsed USING (role)";

async fn snapshot(
    pool: &Pool,
    tenant: &str,
    repo: &str,
    query: &'static str,
    hours: Option<i32>,
) -> anyhow::Result<Value> {
    let sql = format!(
        "WITH sessions AS (
             SELECT p.id, o.tenant_id AS tenant, o.project_role AS role, pa.phase_id,
                    p.agent_runtime_agent AS agent, p.created_at AS started_at, p.ended_at,
                    p.state, p.exit_code, p.current_session_uuid AS session_uuid
               FROM session_owners o JOIN pty_sessions p ON p.id=o.id
               LEFT JOIN plan_attachments pa ON pa.pty_session_id=p.id AND pa.phase_id IS NOT NULL
              WHERE p.repo=$1 AND o.project_role IS NOT NULL AND p.state <> 'deleted'
                AND owner_visible(p.id,$2)
                AND ($3::integer IS NULL OR (p.created_at < now() AND
                     (p.state='live' OR p.ended_at > now()-make_interval(hours => $3))))
         ), recent AS (
             SELECT * FROM sessions WHERE state='live'
             UNION ALL
             (SELECT * FROM sessions WHERE state <> 'live' ORDER BY started_at DESC
              LIMIT CASE WHEN $3::integer IS NULL THEN 50 END)
         ), assignments AS (
             SELECT f.id AS phase_id, f.plan_id, p.title AS plan, f.position, f.title,
                    f.description, f.status, f.status_note, f.assigned_role AS role, f.updated_at
               FROM visible_plans($2) p JOIN plan_phases f ON p.id=f.plan_id
              WHERE p.repo_name=$1 AND p.status='active' AND f.retired_at IS NULL
                AND f.assigned_role IS NOT NULL AND f.status IN ('pending','in_progress')
         )
         {query}"
    );
    Ok(sqlx::query_scalar(&sql)
        .bind(repo)
        .bind(tenant)
        .bind(hours)
        .fetch_one(pool)
        .await?)
}

pub async fn cli(args: &[OsString]) -> anyhow::Result<i32> {
    let mut args: Vec<_> = args
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let tenant = crate::tenant::take_scope(&mut args)?;
    let action = match args.as_slice() {
        [op, repo] if op == "list" => Action::List(repo.clone()),
        [op, repo] if op == "velocity" => Action::Velocity(repo.clone()),
        [op, repo, flag, hours] if op == "velocity" && flag == "--hours" => {
            let hours = hours.parse().context("expected a whole number of hours")?;
            ensure!(hours > 0, "hours must be positive");
            Action::VelocityWindow {
                repo: repo.clone(),
                hours,
            }
        }
        [op, repo, rest @ ..] if op == "vision" && !matches!(repo.as_str(), "help" | "--help") => {
            Action::Vision {
                repo: repo.clone(),
                command: vision::parse(rest)?,
            }
        }
        [op] | [op, _] if op == "vision" => {
            println!("{}", vision::USAGE);
            return Ok(0);
        }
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
            println!("sulion project --tenant testament launch REPO  (stdin JSON with agent [claude|codex], role, instructions, assignment and optional phase_id)
sulion project --tenant testament list REPO
sulion project velocity REPO [--hours N]  (last 50 ended sessions by default, add --hours for all role time in a window)
sulion project vision REPO  (see sulion project vision --help)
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
