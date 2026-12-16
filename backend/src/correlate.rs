//! Unix-socket listener for agent session correlation and PTY-scoped
//! agent runtime state.
//!
//! The backend spawns shells with `SULION_PTY_ID=<uuid>` in their
//! environment. When Claude Code starts a new session in that shell, its
//! `SessionStart` hook reads the env var and posts a single JSON line to
//! this socket:
//!
//! ```json
//! {"pty_id": "<uuid>", "session_uuid": "<uuid>", "agent": "claude-code"}
//! ```
//!
//! The hook ships in the image but runs on the node, which releases on its own
//! timer, so a control plane can outlive the hook that talks to it. The
//! `claude_session_uuid` alias and the agent default exist only for a hook from
//! before that field was renamed; the shipped hook sends the shape above. They
//! come out once no node can still be running the older one.
//!
//! The backend upserts the session row, sets its `pty_session_id`
//! to the PTY, and updates `pty_sessions.current_session_uuid` /
//! `current_session_agent` so the UI can show "this PTY is running
//! agent session X."

mod plan_reads;

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use uuid::Uuid;

use crate::db::Pool;
use crate::plans;

const CORRELATE_IO_TIMEOUT: Duration = Duration::from_millis(750);
const CONTROL_IO_TIMEOUT: Duration = Duration::from_secs(5);
const RUNTIME_UPDATE_RETRY_DELAY: Duration = Duration::from_millis(50);
const RUNTIME_UPDATE_MAX_ATTEMPTS: usize = 20;

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum SocketMsg {
    Control(Box<ControlMsg>),
    Runtime(RuntimeMsg),
    Correlate(CorrelateMsg),
}

#[derive(Debug, Deserialize)]
pub struct CorrelateMsg {
    pub pty_id: Uuid,
    #[serde(alias = "claude_session_uuid")]
    pub session_uuid: Uuid,
    #[serde(default = "default_agent")]
    pub agent: String,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct RuntimeMsg {
    pub pty_id: Uuid,
    pub agent: String,
    pub event: RuntimeEvent,
    #[serde(default)]
    pub exit_code: Option<i32>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct ControlMsg {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tenant: Option<String>,
    pub pty_id: Uuid,
    pub control: ControlRequest,
}

#[derive(Debug, PartialEq, Deserialize, Serialize)]
#[serde(tag = "command", rename_all = "snake_case")]
pub enum ControlRequest {
    PlanStart {
        title: String,
        summary: String,
        #[serde(flatten)]
        guidance: crate::plans::PlanGuidance,
        phases: Vec<crate::plans::NewPhase>,
        all_pending: bool,
    },
    PlanBranch {
        plan_id: Option<Uuid>,
        input: crate::plans::BranchPlanInput,
    },
    PlanTree {
        plan_id: Option<Uuid>,
    },
    PlanCurrent,
    PlanDiagramList,
    PlanDiagramRegister {
        diagram: plans::diagrams::Diagram,
    },
    PlanList {
        include_closed: bool,
    },
    PlanLookup {
        title: String,
    },
    PlanShow {
        plan_id: Option<Uuid>,
    },
    PlanEdit {
        plan_id: Option<Uuid>,
        input: Box<crate::plans::DirectEdit<crate::plans::PhaseReference>>,
    },
    PlanReview {
        plan_id: Option<Uuid>,
        phase_id: Option<crate::plans::PhaseReference>,
    },
    PlanUpdate {
        plan_id: Option<Uuid>,
        input: crate::plans::UpdatePlanInput,
    },
    PlanPatch {
        plan_id: Option<Uuid>,
        input: crate::plans::PlanPatch<Option<i64>>,
    },
    PlanCommands {
        plan_id: Option<Uuid>,
        input: crate::plans::PlanCommands,
    },
    PlanAddPhase {
        plan_id: Option<Uuid>,
        phase: crate::plans::NewPhase,
    },
    PlanUpdatePhase {
        plan_id: Option<Uuid>,
        phase_reference: String,
        input: crate::plans::UpdatePhaseInput,
    },
    PlanAttach {
        plan_id: Uuid,
    },
    PlanDetach {
        plan_id: Option<Uuid>,
    },
    PlanHistory {
        plan_id: Option<Uuid>,
    },
    ActivitySet {
        state: crate::activity::ActivityState,
        summary: Option<String>,
        reason: Option<String>,
    },
    ActivityClear,
    ActivityGet,
    AntigravityStatus {
        session_uuid: Option<Uuid>,
        activity: crate::activity::ActivityState,
        reason: Option<String>,
    },
    /// Agent-chosen terminal name. `None` clears it. Complements the
    /// user's label — never overwrites it.
    SessionNameSet {
        name: Option<String>,
    },
    SessionNameGet,
    /// Transcript archive: queue a cycle run (optionally a dry run that
    /// only reports the eligible sets). Executed by the control process's
    /// archive loop; the response is the queued request.
    ArchiveRun {
        #[serde(default)]
        dry_run: bool,
    },
    /// Queue a restore of purged sessions in scope.
    ArchiveRestore {
        scope: crate::archive::RestoreScope,
    },
    ArchiveStatus,
    ArchiveList {
        #[serde(default)]
        limit: Option<i64>,
    },
    /// Queue a check of every archived session's object against its row;
    /// `deep` downloads and re-hashes each object.
    ArchiveVerify {
        #[serde(default)]
        deep: bool,
    },
    /// Shared Brain service operations invoked from a PTY via `sulion brain`.
    Brain(Box<crate::brain::control::BrainControlRequest>),
    MaintenanceReport {
        name: String,
        args: Value,
    },
}

#[derive(Debug, Deserialize, Serialize)]
pub struct ControlResponse {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeEvent {
    Running,
    Exited,
}

fn default_agent() -> String {
    "claude-code".to_string()
}

/// Map a PTY-facing agent identity to the agent that labels its transcript.
///
/// `fugu` runs through the Codex launcher and writes a Codex-format rollout, so
/// its `events`/`claude_sessions` rows are ingested as `codex`. Binding the
/// session row as `codex` keeps it consistent with the ingester (which knows
/// only the transcript source) instead of flapping between `fugu` and `codex`
/// on every poll. The `fugu` identity lives on the PTY row's
/// `current_session_agent`, which the ingester never touches.
fn transcript_agent(display_agent: &str) -> &str {
    match display_agent {
        "fugu" => "codex",
        other => other,
    }
}

/// Bind the socket and run an accept loop. The socket file is removed
/// if it already exists (stale from a crashed prior instance).
pub async fn run(pool: Pool, sock_path: PathBuf) -> anyhow::Result<()> {
    if sock_path.exists() {
        let _ = std::fs::remove_file(&sock_path);
    }
    if let Some(parent) = sock_path.parent() {
        std::fs::create_dir_all(parent).ok();
    }

    let listener = UnixListener::bind(&sock_path)?;
    tracing::info!(path = %sock_path.display(), "correlate socket listening");

    loop {
        match listener.accept().await {
            Ok((stream, _)) => {
                let pool = pool.clone();
                tokio::spawn(async move {
                    if let Err(err) = handle_conn(&pool, stream).await {
                        tracing::warn!(%err, "correlate: handle_conn error");
                    }
                });
            }
            Err(err) => {
                tracing::warn!(%err, "correlate: accept error");
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        }
    }
}

async fn handle_conn(pool: &Pool, stream: UnixStream) -> anyhow::Result<()> {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    let bytes_read = tokio::time::timeout(CORRELATE_IO_TIMEOUT, reader.read_line(&mut line))
        .await
        .map_err(|_| timeout_error("waiting for correlate payload"))??;
    if bytes_read == 0 {
        return Ok(());
    }
    let line = line.trim();
    if line.is_empty() {
        return Ok(());
    }
    let msg: SocketMsg = serde_json::from_str(line)?;
    let response = match msg {
        SocketMsg::Runtime(msg) => {
            apply_runtime(pool, &msg).await?;
            b"ok\n".to_vec()
        }
        SocketMsg::Correlate(msg) => {
            apply(pool, &msg).await?;
            b"ok\n".to_vec()
        }
        SocketMsg::Control(msg) => {
            let response = match dispatch_control(pool, *msg).await {
                Ok(data) => ControlResponse {
                    ok: true,
                    data: Some(data),
                    error: None,
                },
                Err(err) => ControlResponse {
                    ok: false,
                    data: None,
                    error: Some(err.to_string()),
                },
            };
            let mut encoded = serde_json::to_vec(&response)?;
            encoded.push(b'\n');
            encoded
        }
    };

    let _ = tokio::time::timeout(CORRELATE_IO_TIMEOUT, reader.get_mut().write_all(&response)).await;
    Ok(())
}

async fn dispatch_control(pool: &Pool, msg: ControlMsg) -> anyhow::Result<Value> {
    if let ControlRequest::AntigravityStatus {
        session_uuid,
        activity,
        reason,
    } = &msg.control
    {
        crate::agent::apply_antigravity_status(
            pool,
            msg.pty_id,
            *session_uuid,
            *activity,
            reason.as_deref(),
        )
        .await?;
        Ok(Value::Null)
    } else {
        let scope = crate::tenant::control_scope(pool, &msg).await?;
        crate::tenant::SCOPE
            .scope(scope, dispatch_pty_control(pool, msg))
            .await
    }
}

async fn dispatch_pty_control(pool: &Pool, msg: ControlMsg) -> anyhow::Result<Value> {
    let (actor, repo_name) = plans::PlanActor::for_pty(pool, msg.pty_id).await?;
    match msg.control {
        ControlRequest::PlanStart {
            title,
            summary,
            guidance,
            phases,
            all_pending,
        } => {
            let input = plans::CreatePlanInput {
                repo_name,
                title,
                summary,
                guidance,
                phases,
                all_pending,
                attach_current_pty: true,
            };
            Ok(serde_json::to_value(
                plans::create(pool, input, &actor).await?,
            )?)
        }
        ControlRequest::PlanBranch { plan_id, input } => {
            let parent_id = plans::resolve_plan_id(pool, msg.pty_id, plan_id, &repo_name).await?;
            Ok(serde_json::to_value(
                plans::branch(pool, parent_id, input, &actor).await?,
            )?)
        }
        request @ (ControlRequest::PlanCurrent
        | ControlRequest::PlanTree { .. }
        | ControlRequest::PlanDiagramList
        | ControlRequest::PlanDiagramRegister { .. }
        | ControlRequest::PlanList { .. }
        | ControlRequest::PlanLookup { .. }
        | ControlRequest::PlanShow { .. }
        | ControlRequest::PlanReview { .. }) => {
            plan_reads::dispatch(pool, msg.pty_id, &repo_name, request).await
        }
        ControlRequest::PlanEdit { plan_id, input } => {
            let id = plans::resolve_plan_id(pool, msg.pty_id, plan_id, &repo_name).await?;
            Ok(serde_json::to_value(
                plans::apply_direct(pool, id, *input, &actor, "pty", None, Some(&repo_name))
                    .await?,
            )?)
        }
        ControlRequest::PlanUpdate { plan_id, input } => {
            let id = plans::resolve_plan_id(pool, msg.pty_id, plan_id, &repo_name).await?;
            Ok(serde_json::to_value(
                plans::update(pool, id, input, &actor, false).await?,
            )?)
        }
        ControlRequest::PlanPatch { plan_id, input } => {
            let id = plans::resolve_plan_id(pool, msg.pty_id, plan_id, &repo_name).await?;
            Ok(serde_json::to_value(
                plans::apply_patch(pool, id, input, &actor, "pty", None, Some(&repo_name)).await?,
            )?)
        }
        ControlRequest::PlanCommands { plan_id, input } => {
            let id = plans::resolve_plan_id(pool, msg.pty_id, plan_id, &repo_name).await?;
            Ok(serde_json::to_value(
                plans::apply_commands(pool, id, input, &actor, "pty", None, Some(&repo_name))
                    .await?,
            )?)
        }
        ControlRequest::PlanAddPhase { plan_id, phase } => {
            let id = plans::resolve_plan_id(pool, msg.pty_id, plan_id, &repo_name).await?;
            Ok(serde_json::to_value(
                plans::add_phase(pool, id, phase, &actor).await?,
            )?)
        }
        ControlRequest::PlanUpdatePhase {
            plan_id,
            phase_reference,
            input,
        } => {
            let id = plans::resolve_plan_id(pool, msg.pty_id, plan_id, &repo_name).await?;
            let phase = phase_reference.parse::<plans::PhaseReference>()?;
            Ok(serde_json::to_value(
                plans::update_phase(pool, id, phase, input, &actor, false).await?,
            )?)
        }
        ControlRequest::PlanAttach { plan_id } => Ok(serde_json::to_value(
            plans::attach(pool, plan_id, msg.pty_id, &actor).await?,
        )?),
        ControlRequest::PlanDetach { plan_id } => {
            let id = plans::resolve_plan_id(pool, msg.pty_id, plan_id, &repo_name).await?;
            Ok(serde_json::to_value(
                plans::detach(pool, id, msg.pty_id, &actor).await?,
            )?)
        }
        ControlRequest::PlanHistory { plan_id } => {
            let id = plans::resolve_plan_id(pool, msg.pty_id, plan_id, &repo_name).await?;
            Ok(serde_json::to_value(plans::events(pool, id).await?)?)
        }
        ControlRequest::ActivitySet {
            state,
            summary,
            reason,
        } => Ok(serde_json::to_value(
            crate::activity::set(
                pool,
                msg.pty_id,
                state,
                summary.as_deref(),
                reason.as_deref(),
                "agent",
                "explicit",
            )
            .await?,
        )?),
        ControlRequest::ActivityClear => {
            crate::activity::clear(pool, msg.pty_id).await?;
            Ok(serde_json::json!({ "cleared": true }))
        }
        ControlRequest::ActivityGet => {
            let activity: Option<crate::activity::ActivityRecord> = sqlx::query_as(
                "SELECT pty_session_id, state, summary, reason, source, confidence, updated_at \
                   FROM session_activity_state WHERE pty_session_id = $1",
            )
            .bind(msg.pty_id)
            .fetch_optional(pool)
            .await?;
            Ok(serde_json::to_value(activity)?)
        }
        control @ (ControlRequest::SessionNameSet { .. } | ControlRequest::SessionNameGet) => {
            dispatch_session_name(pool, msg.pty_id, control).await
        }
        ControlRequest::MaintenanceReport { name, args } => {
            crate::maintenance::report::report(pool, msg.pty_id, &name, args).await
        }
        ControlRequest::Brain(request) => {
            crate::brain::control::dispatch(pool, msg.pty_id, &repo_name, *request).await
        }
        // Every remaining variant is an archive command; the helper refuses
        // anything else, so a new non-archive variant cannot fall through.
        archive => dispatch_archive(pool, msg.pty_id, archive).await,
    }
}

async fn dispatch_session_name(
    pool: &Pool,
    pty_id: Uuid,
    control: ControlRequest,
) -> anyhow::Result<Value> {
    match control {
        ControlRequest::SessionNameSet { name } => {
            let cleaned = match name.as_deref().map(str::trim) {
                None | Some("") => None,
                Some(value) if value.chars().count() > 100 => {
                    anyhow::bail!("agent name must be 100 characters or fewer")
                }
                Some(value) => Some(value.to_string()),
            };
            sqlx::query("UPDATE pty_sessions SET agent_label = $2 WHERE id = $1")
                .bind(pty_id)
                .bind(cleaned.as_deref())
                .execute(pool)
                .await?;
            Ok(serde_json::json!({ "agent_label": cleaned }))
        }
        ControlRequest::SessionNameGet => {
            let label: Option<String> =
                sqlx::query_scalar("SELECT agent_label FROM pty_sessions WHERE id = $1")
                    .bind(pty_id)
                    .fetch_optional(pool)
                    .await?
                    .flatten();
            Ok(serde_json::json!({ "agent_label": label }))
        }
        _ => anyhow::bail!("invalid session name command"),
    }
}

/// Transcript archive commands: queue work for the control process's loop
/// or read its state. The PTY is recorded as the requester.
async fn dispatch_archive(
    pool: &Pool,
    pty_id: Uuid,
    request: ControlRequest,
) -> anyhow::Result<Value> {
    use crate::archive;
    let requested_by = format!("pty:{pty_id}");
    match request {
        ControlRequest::ArchiveRun { dry_run } => Ok(serde_json::to_value(
            archive::requests::enqueue_run(pool, dry_run, Some(&requested_by)).await?,
        )?),
        ControlRequest::ArchiveRestore { scope } => Ok(serde_json::to_value(
            archive::requests::enqueue_restore(pool, &scope, Some(&requested_by)).await?,
        )?),
        ControlRequest::ArchiveStatus => Ok(serde_json::to_value(archive::status(pool).await?)?),
        ControlRequest::ArchiveList { limit } => Ok(serde_json::to_value(
            archive::requests::recent(pool, limit.unwrap_or(20)).await?,
        )?),
        ControlRequest::ArchiveVerify { deep } => Ok(serde_json::to_value(
            archive::requests::enqueue_verify(pool, deep, Some(&requested_by)).await?,
        )?),
        other => anyhow::bail!("not an archive request: {other:?}"),
    }
}

/// Apply a correlation to the database. Idempotent and race-tolerant:
/// the ingester or the hook might arrive first; both upsert.
pub async fn apply(pool: &Pool, msg: &CorrelateMsg) -> anyhow::Result<()> {
    // Upsert agent session with the pty linkage.
    sqlx::query(
        "INSERT INTO claude_sessions (session_uuid, agent, pty_session_id) \
         VALUES ($1, $2, $3) \
         ON CONFLICT (session_uuid) DO UPDATE \
           SET agent = EXCLUDED.agent, \
               pty_session_id = EXCLUDED.pty_session_id",
    )
    .bind(msg.session_uuid)
    .bind(transcript_agent(&msg.agent))
    .bind(msg.pty_id)
    .execute(pool)
    .await?;

    // An agent session lives in exactly one PTY. Resuming it in a new PTY
    // moves it there, so first release it from whichever PTY held it —
    // otherwise the old (usually dead) PTY keeps listing the same
    // conversation and the sidebar shows it twice.
    sqlx::query(
        "UPDATE pty_sessions \
         SET current_session_uuid = NULL, \
             current_session_agent = NULL \
         WHERE current_session_uuid = $2 AND id <> $1",
    )
    .bind(msg.pty_id)
    .bind(msg.session_uuid)
    .execute(pool)
    .await?;

    // Point the PTY row at this now-current agent session.
    //
    // `current_claude_session_uuid` is deliberately no longer written. It held
    // the same value as `current_session_uuid` for Claude rows and NULL for
    // everything else, and nothing reads it any more. The column stays until a
    // later release drops it, so that this backend and an older one writing the
    // old shape can run against the same database.
    sqlx::query(
        "UPDATE pty_sessions \
         SET current_session_uuid = $2, \
             current_session_agent = $3, \
             current_session_correlated_at = NOW() \
         WHERE id = $1",
    )
    .bind(msg.pty_id)
    .bind(msg.session_uuid)
    .bind(&msg.agent)
    .execute(pool)
    .await?;

    tracing::info!(
        pty = %msg.pty_id,
        session = %msg.session_uuid,
        agent = %msg.agent,
        "correlation recorded",
    );
    Ok(())
}

/// Apply a PTY-scoped agent runtime transition. This intentionally does
/// not carry transcript session ids: it is the process lifecycle for the
/// first-class agent binary running inside the PTY.
pub async fn apply_runtime(pool: &Pool, msg: &RuntimeMsg) -> anyhow::Result<()> {
    match msg.event {
        RuntimeEvent::Running => {
            let mut rows_affected = 0;
            for attempt in 0..RUNTIME_UPDATE_MAX_ATTEMPTS {
                let result = sqlx::query(
                    "UPDATE pty_sessions \
                     SET agent_runtime_agent = $2, \
                         agent_runtime_state = 'running', \
                         agent_runtime_started_at = COALESCE(agent_runtime_started_at, NOW()), \
                         agent_runtime_ended_at = NULL, \
                         agent_runtime_exit_code = NULL \
                     WHERE id = $1 AND state = 'live'",
                )
                .bind(msg.pty_id)
                .bind(&msg.agent)
                .execute(pool)
                .await?;
                rows_affected = result.rows_affected();
                if rows_affected > 0 {
                    break;
                }
                if attempt + 1 < RUNTIME_UPDATE_MAX_ATTEMPTS {
                    tokio::time::sleep(RUNTIME_UPDATE_RETRY_DELAY).await;
                }
            }
            if rows_affected == 0 {
                tracing::warn!(
                    pty = %msg.pty_id,
                    agent = %msg.agent,
                    "agent runtime running event matched no live PTY",
                );
            }
            if rows_affected > 0 {
                crate::activity::set(
                    pool,
                    msg.pty_id,
                    crate::activity::ActivityState::Unknown,
                    None,
                    None,
                    "launcher",
                    "unknown",
                )
                .await?;
            }
        }
        RuntimeEvent::Exited => {
            sqlx::query(
                "UPDATE pty_sessions \
                 SET agent_runtime_agent = COALESCE(agent_runtime_agent, $2), \
                     agent_runtime_state = 'exited', \
                     agent_runtime_ended_at = NOW(), \
                     agent_runtime_exit_code = $3 \
                 WHERE id = $1 \
                   AND agent_runtime_state IN ('starting', 'running') \
                   AND (agent_runtime_agent IS NULL OR agent_runtime_agent = $2)",
            )
            .bind(msg.pty_id)
            .bind(&msg.agent)
            .bind(msg.exit_code)
            .execute(pool)
            .await?;
            crate::activity::clear(pool, msg.pty_id).await?;
        }
    }

    tracing::info!(
        pty = %msg.pty_id,
        agent = %msg.agent,
        event = ?msg.event,
        exit_code = ?msg.exit_code,
        "agent runtime recorded",
    );
    Ok(())
}

pub async fn send_for_agent(
    sock: &Path,
    pty_id: Uuid,
    session_uuid: Uuid,
    agent: &str,
) -> std::io::Result<()> {
    let mut s = tokio::time::timeout(CORRELATE_IO_TIMEOUT, UnixStream::connect(sock))
        .await
        .map_err(|_| timeout_error("connecting to correlate socket"))??;
    let line = correlate_msg_line(pty_id, session_uuid, agent);
    tokio::time::timeout(CORRELATE_IO_TIMEOUT, s.write_all(line.as_bytes()))
        .await
        .map_err(|_| timeout_error("writing correlate payload"))??;
    let mut ack = [0u8; 4];
    match tokio::time::timeout(CORRELATE_IO_TIMEOUT, s.read(&mut ack)).await {
        Ok(Ok(0)) => Err(unexpected_ack_eof()),
        Ok(Ok(_)) => Ok(()),
        Ok(Err(err)) => Err(err),
        Err(_) => Err(timeout_error("waiting for correlate ack")),
    }
}

pub async fn send_agent_runtime(
    sock: &Path,
    pty_id: Uuid,
    agent: &str,
    event: RuntimeEvent,
    exit_code: Option<i32>,
) -> std::io::Result<()> {
    let mut s = tokio::time::timeout(CORRELATE_IO_TIMEOUT, UnixStream::connect(sock))
        .await
        .map_err(|_| timeout_error("connecting to correlate socket"))??;
    let line = runtime_msg_line(pty_id, agent, event, exit_code);
    tokio::time::timeout(CORRELATE_IO_TIMEOUT, s.write_all(line.as_bytes()))
        .await
        .map_err(|_| timeout_error("writing runtime payload"))??;
    let mut ack = [0u8; 4];
    match tokio::time::timeout(CORRELATE_IO_TIMEOUT, s.read(&mut ack)).await {
        Ok(Ok(0)) => Err(unexpected_ack_eof()),
        Ok(Ok(_)) => Ok(()),
        Ok(Err(err)) => Err(err),
        Err(_) => Err(timeout_error("waiting for runtime ack")),
    }
}

pub(crate) async fn call(control: ControlRequest) -> anyhow::Result<ControlResponse> {
    let pty_id = std::env::var("SULION_PTY_ID")
        .map_err(|_| anyhow::anyhow!("SULION_PTY_ID is required inside a Sulion PTY"))?;
    let pty_id = Uuid::parse_str(&pty_id).map_err(|_| anyhow::anyhow!("invalid SULION_PTY_ID"))?;
    let socket = std::env::var_os("SULION_CORRELATE_SOCK")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/run/sulion/correlate.sock"));
    send_control(&socket, pty_id, control)
        .await
        .map_err(Into::into)
}

pub async fn send_control(
    sock: &Path,
    pty_id: Uuid,
    control: ControlRequest,
) -> std::io::Result<ControlResponse> {
    let mut stream = tokio::time::timeout(CONTROL_IO_TIMEOUT, UnixStream::connect(sock))
        .await
        .map_err(|_| control_timeout_error("connecting to control socket"))??;
    let payload = serde_json::to_vec(&ControlMsg {
        pty_id,
        control,
        tenant: crate::tenant::selected(),
    })
    .map_err(|err| io::Error::new(io::ErrorKind::InvalidInput, err))?;
    tokio::time::timeout(CONTROL_IO_TIMEOUT, stream.write_all(&payload))
        .await
        .map_err(|_| control_timeout_error("writing control payload"))??;
    tokio::time::timeout(CONTROL_IO_TIMEOUT, stream.write_all(b"\n"))
        .await
        .map_err(|_| control_timeout_error("terminating control payload"))??;
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    let read = tokio::time::timeout(CONTROL_IO_TIMEOUT, reader.read_line(&mut line))
        .await
        .map_err(|_| control_timeout_error("waiting for control response"))??;
    if read == 0 {
        return Err(unexpected_ack_eof());
    }
    serde_json::from_str(&line).map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))
}

pub fn send_blocking_for_agent(
    sock: &Path,
    pty_id: Uuid,
    session_uuid: Uuid,
    agent: &str,
) -> std::io::Result<()> {
    use std::io::{Read, Write};
    let mut s = std::os::unix::net::UnixStream::connect(sock)?;
    s.set_write_timeout(Some(CORRELATE_IO_TIMEOUT))?;
    s.set_read_timeout(Some(CORRELATE_IO_TIMEOUT))?;
    let line = correlate_msg_line(pty_id, session_uuid, agent);
    s.write_all(line.as_bytes())?;
    s.flush()?;
    let mut ack = [0u8; 4];
    match s.read(&mut ack) {
        Ok(0) => Err(unexpected_ack_eof()),
        Ok(_) => Ok(()),
        Err(err) => Err(err),
    }
}

fn correlate_msg_line(pty_id: Uuid, session_uuid: Uuid, agent: &str) -> String {
    format!(
        "{{\"pty_id\":\"{pty_id}\",\"session_uuid\":\"{session_uuid}\",\"agent\":\"{agent}\"}}\n"
    )
}

fn runtime_msg_line(
    pty_id: Uuid,
    agent: &str,
    event: RuntimeEvent,
    exit_code: Option<i32>,
) -> String {
    let msg = RuntimeMsg {
        pty_id,
        agent: agent.to_string(),
        event,
        exit_code,
    };
    format!(
        "{}\n",
        serde_json::to_string(&msg).expect("serialize runtime msg")
    )
}

fn timeout_error(phase: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::TimedOut,
        format!("timed out {phase} after {:?}", CORRELATE_IO_TIMEOUT),
    )
}

fn control_timeout_error(phase: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::TimedOut,
        format!("timed out {phase} after {CONTROL_IO_TIMEOUT:?}"),
    )
}

fn unexpected_ack_eof() -> io::Error {
    io::Error::new(
        io::ErrorKind::UnexpectedEof,
        "correlate socket closed before ACK",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fugu_binds_its_transcript_row_as_codex() {
        // The PTY badge reads `fugu`, but the on-disk rollout is Codex-format,
        // so the transcript row stays `codex` and never flaps against the
        // ingester.
        assert_eq!(transcript_agent("fugu"), "codex");
        assert_eq!(transcript_agent("codex"), "codex");
        assert_eq!(transcript_agent("claude-code"), "claude-code");
    }

    #[test]
    /// The shape `hooks/session-start.sh` sends.
    fn parse_correlate_msg() {
        let pty = Uuid::new_v4();
        let session = Uuid::new_v4();
        let json =
            format!(r#"{{"pty_id":"{pty}","session_uuid":"{session}","agent":"claude-code"}}"#);
        let parsed: CorrelateMsg = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.pty_id, pty);
        assert_eq!(parsed.session_uuid, session);
        assert_eq!(parsed.agent, "claude-code");
    }

    #[test]
    /// The shape a hook from before the rename sends. A node releases on its own
    /// timer, so this has to keep parsing until no old hook can still be running.
    fn parse_correlate_msg_from_a_pre_rename_hook() {
        let pty = Uuid::new_v4();
        let session = Uuid::new_v4();
        let json = format!(r#"{{"pty_id":"{pty}","claude_session_uuid":"{session}"}}"#);
        let parsed: CorrelateMsg = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.pty_id, pty);
        assert_eq!(parsed.session_uuid, session);
        assert_eq!(parsed.agent, "claude-code");
    }

    #[test]
    fn parse_runtime_msg() {
        let pty = Uuid::new_v4();
        let json = format!(r#"{{"pty_id":"{pty}","agent":"codex","event":"running"}}"#);
        let parsed: SocketMsg = serde_json::from_str(&json).unwrap();
        match parsed {
            SocketMsg::Runtime(msg) => {
                assert_eq!(msg.pty_id, pty);
                assert_eq!(msg.agent, "codex");
                assert!(matches!(msg.event, RuntimeEvent::Running));
                assert_eq!(msg.exit_code, None);
            }
            SocketMsg::Correlate(_) => panic!("parsed runtime as correlate"),
            SocketMsg::Control(_) => panic!("parsed runtime as control"),
        }
    }

    #[test]
    fn parse_control_msg() {
        let raw = r#"{"pty_id":"00000000-0000-0000-0000-000000000001","control":{"command":"activity_set","state":"working","summary":"schema","reason":null}}"#;
        let msg: SocketMsg = serde_json::from_str(raw).unwrap();
        assert!(matches!(
            msg,
            SocketMsg::Control(msg) if matches!(msg.control,
                ControlRequest::ActivitySet {
                    state: crate::activity::ActivityState::Working,
                    ..
                }
            )
        ));
    }
}
