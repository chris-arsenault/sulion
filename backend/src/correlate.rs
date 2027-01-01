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

mod names;
mod plan_control;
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
const DISPATCH_IO_TIMEOUT: Duration = Duration::from_secs(70);
const RUNTIME_UPDATE_RETRY_DELAY: Duration = Duration::from_millis(50);
const RUNTIME_UPDATE_MAX_ATTEMPTS: usize = 20;

#[derive(Clone)]
pub struct CorrelateContext {
    pub pool: Pool,
    pub dispatch: plans::dispatch::DispatchLink,
}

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
    Message(crate::message::Request),

    // Unified Plan Tree commands (ADR 0046)
    PlanTree {
        node_id: Option<Uuid>,
        #[serde(default)]
        include_closed: bool,
    },
    PlanShow {
        node_id: Option<Uuid>,
    },
    PlanCurrent,
    PlanReady {
        root_id: Option<Uuid>,
    },
    PlanQuestions {
        root_id: Option<Uuid>,
    },
    PlanHistory {
        node_id: Option<Uuid>,
    },
    PlanLookup {
        query: String,
    },
    PlanCreateNode {
        input: plans::CreateNodeInput,
    },
    PlanEditNode {
        node_id: Option<Uuid>,
        input: plans::EditNodeInput,
    },
    PlanMoveNode {
        node_id: Uuid,
        input: plans::MoveNodeInput,
    },
    PlanAddDependency {
        node_id: Uuid,
        depends_on_id: Uuid,
    },
    PlanRemoveDependency {
        node_id: Uuid,
        depends_on_id: Uuid,
    },
    PlanAddEntry {
        node_id: Option<Uuid>,
        input: plans::CreateEntryInput,
    },
    PlanEditEntry {
        entry_id: Uuid,
        input: plans::EditEntryInput,
    },
    PlanRetireEntry {
        entry_id: Uuid,
        #[serde(default)]
        superseded_by: Option<Uuid>,
    },
    PlanSetBasis {
        node_id: Uuid,
        entry_ids: Vec<Uuid>,
    },
    PlanRecordEvidence {
        node_id: Option<Uuid>,
        input: plans::RecordEvidenceInput,
    },
    PlanPatch {
        input: plans::PlanPatchInput,
    },
    PlanAttach {
        node_id: Uuid,
    },
    PlanDetach {
        node_id: Option<Uuid>,
    },
    PlanDiagramList,
    PlanDiagramRegister {
        diagram: plans::diagrams::Diagram,
    },
    PlanDiagramAttach {
        node_id: Option<Uuid>,
        workspace_id: Uuid,
        #[serde(default)]
        object_id: String,
    },
    PlanDiagramDetach {
        node_id: Option<Uuid>,
        workspace_id: Uuid,
        #[serde(default)]
        object_id: Option<String>,
    },
    PlanDispatch {
        input: plans::DispatchNodeInput,
    },
    PlanWorkers {
        root_id: Option<Uuid>,
    },
    PlanWorkerStatus {
        pty_id: Uuid,
    },
    PlanWorkerInterrupt {
        pty_id: Uuid,
    },
    PlanIntegrate {
        input: plans::IntegrateNodeInput,
    },

    // Activity & terminal naming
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
    /// Agent-chosen terminal name. The first one in a conversation is the
    /// session focus and later ones are the current task, unless `focus`
    /// replaces the focus itself. `None` clears both. Complements the user's
    /// label — never overwrites it.
    SessionNameSet {
        name: Option<String>,
        #[serde(default)]
        focus: bool,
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

impl From<anyhow::Result<Value>> for ControlResponse {
    fn from(result: anyhow::Result<Value>) -> Self {
        match result {
            Ok(data) => Self {
                ok: true,
                data: Some(data),
                error: None,
            },
            Err(err) => Self {
                ok: false,
                data: None,
                error: Some(err.to_string()),
            },
        }
    }
}

impl ControlResponse {
    fn line(&self) -> serde_json::Result<Vec<u8>> {
        let mut encoded = serde_json::to_vec(self)?;
        encoded.push(b'\n');
        Ok(encoded)
    }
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
    run_with_dispatch(pool, sock_path, plans::dispatch::DispatchLink::Unavailable).await
}

pub async fn run_with_dispatch(
    pool: Pool,
    sock_path: PathBuf,
    dispatch: plans::dispatch::DispatchLink,
) -> anyhow::Result<()> {
    run_with_context(CorrelateContext { pool, dispatch }, sock_path).await
}

pub async fn run_with_context(ctx: CorrelateContext, sock_path: PathBuf) -> anyhow::Result<()> {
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
                let ctx = ctx.clone();
                tokio::spawn(async move {
                    if let Err(err) = handle_conn(&ctx, stream).await {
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

async fn handle_conn(ctx: &CorrelateContext, stream: UnixStream) -> anyhow::Result<()> {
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
            apply_runtime(&ctx.pool, &msg).await?;
            b"ok\n".to_vec()
        }
        SocketMsg::Correlate(msg) => {
            apply(&ctx.pool, &msg).await?;
            b"ok\n".to_vec()
        }
        SocketMsg::Control(msg) => {
            ControlResponse::from(dispatch_control(ctx, *msg).await).line()?
        }
    };

    let _ = tokio::time::timeout(CORRELATE_IO_TIMEOUT, reader.get_mut().write_all(&response)).await;
    Ok(())
}

async fn dispatch_control(ctx: &CorrelateContext, msg: ControlMsg) -> anyhow::Result<Value> {
    if let ControlRequest::AntigravityStatus {
        session_uuid,
        activity,
        reason,
    } = &msg.control
    {
        crate::agent::apply_antigravity_status(
            &ctx.pool,
            msg.pty_id,
            *session_uuid,
            *activity,
            reason.as_deref(),
        )
        .await?;
        Ok(Value::Null)
    } else {
        let scope = crate::tenant::control_scope(&ctx.pool, &msg).await?;
        crate::tenant::SCOPE
            .scope(scope, dispatch_pty_control(ctx, msg))
            .await
    }
}

async fn dispatch_pty_control(ctx: &CorrelateContext, msg: ControlMsg) -> anyhow::Result<Value> {
    let pool = &ctx.pool;
    let (actor, repo_name) = plans::PlanActor::for_pty(pool, msg.pty_id).await?;
    match msg.control {
        request @ (ControlRequest::PlanTree { .. }
        | ControlRequest::PlanShow { .. }
        | ControlRequest::PlanCurrent
        | ControlRequest::PlanReady { .. }
        | ControlRequest::PlanQuestions { .. }
        | ControlRequest::PlanHistory { .. }
        | ControlRequest::PlanLookup { .. }
        | ControlRequest::PlanDiagramList
        | ControlRequest::PlanDiagramRegister { .. }) => {
            plan_reads::dispatch(pool, msg.pty_id, &repo_name, request).await
        }
        request @ (ControlRequest::PlanCreateNode { .. }
        | ControlRequest::PlanEditNode { .. }
        | ControlRequest::PlanMoveNode { .. }
        | ControlRequest::PlanAddDependency { .. }
        | ControlRequest::PlanRemoveDependency { .. }
        | ControlRequest::PlanAddEntry { .. }
        | ControlRequest::PlanEditEntry { .. }
        | ControlRequest::PlanRetireEntry { .. }
        | ControlRequest::PlanSetBasis { .. }
        | ControlRequest::PlanRecordEvidence { .. }
        | ControlRequest::PlanPatch { .. }
        | ControlRequest::PlanAttach { .. }
        | ControlRequest::PlanDetach { .. }
        | ControlRequest::PlanDiagramAttach { .. }
        | ControlRequest::PlanDiagramDetach { .. }
        | ControlRequest::PlanDispatch { .. }
        | ControlRequest::PlanWorkers { .. }
        | ControlRequest::PlanWorkerStatus { .. }
        | ControlRequest::PlanWorkerInterrupt { .. }
        | ControlRequest::PlanIntegrate { .. }) => {
            plan_control::dispatch(ctx, msg.pty_id, &repo_name, &actor, request).await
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
        ControlRequest::Message(request) => {
            crate::message::dispatch(pool, msg.pty_id, &repo_name, request).await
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
            names::dispatch(pool, msg.pty_id, control).await
        }
        ControlRequest::MaintenanceReport { name, args } => {
            crate::maintenance::report::report(pool, msg.pty_id, &name, args).await
        }
        ControlRequest::Brain(request) => {
            crate::brain::control::dispatch(pool, msg.pty_id, &repo_name, *request).await
        }
        archive => dispatch_archive(pool, msg.pty_id, archive).await,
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

    let carried: Option<(Option<String>, Option<String>)> = sqlx::query_as(
        "UPDATE pty_sessions \
         SET current_session_uuid = NULL, \
             current_session_agent = NULL \
         WHERE current_session_uuid = $2 AND id <> $1 \
         RETURNING agent_label, agent_task",
    )
    .bind(msg.pty_id)
    .bind(msg.session_uuid)
    .fetch_optional(pool)
    .await?;
    let (focus, task) = carried.unwrap_or_default();

    sqlx::query(
        "UPDATE pty_sessions \
         SET current_session_uuid = $2, \
             current_session_agent = $3, \
             current_session_correlated_at = NOW(), \
             agent_label = CASE WHEN current_session_uuid <> $2 THEN $4 \
                                ELSE COALESCE(agent_label, $4) END, \
             agent_task = CASE WHEN current_session_uuid <> $2 OR agent_label IS NULL THEN $5 \
                               ELSE agent_task END \
         WHERE id = $1",
    )
    .bind(msg.pty_id)
    .bind(msg.session_uuid)
    .bind(&msg.agent)
    .bind(focus)
    .bind(task)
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

pub(crate) fn socket_path() -> PathBuf {
    std::env::var_os("SULION_CORRELATE_SOCK")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/run/sulion/correlate.sock"))
}

pub(crate) async fn call(control: ControlRequest) -> anyhow::Result<ControlResponse> {
    let pty_id = std::env::var("SULION_PTY_ID")
        .map_err(|_| anyhow::anyhow!("SULION_PTY_ID is required inside a Sulion PTY"))?;
    let pty_id = Uuid::parse_str(&pty_id).map_err(|_| anyhow::anyhow!("invalid SULION_PTY_ID"))?;
    let timeout = match &control {
        ControlRequest::PlanDispatch { .. }
        | ControlRequest::PlanIntegrate { .. }
        | ControlRequest::PlanWorkerInterrupt { .. } => DISPATCH_IO_TIMEOUT,
        _ => CONTROL_IO_TIMEOUT,
    };
    send_payload(
        &socket_path(),
        &ControlMsg {
            pty_id,
            control,
            tenant: crate::tenant::selected(),
        },
        timeout,
    )
    .await
    .map_err(Into::into)
}

pub async fn send_control(
    sock: &Path,
    pty_id: Uuid,
    control: ControlRequest,
) -> std::io::Result<ControlResponse> {
    send_payload(
        sock,
        &ControlMsg {
            pty_id,
            control,
            tenant: crate::tenant::selected(),
        },
        CONTROL_IO_TIMEOUT,
    )
    .await
}

pub(crate) async fn send_payload(
    sock: &Path,
    msg: &impl Serialize,
    timeout: Duration,
) -> io::Result<ControlResponse> {
    let mut stream = tokio::time::timeout(CONTROL_IO_TIMEOUT, UnixStream::connect(sock))
        .await
        .map_err(|_| control_timeout_error("connecting to control socket"))??;
    let payload =
        serde_json::to_vec(msg).map_err(|err| io::Error::new(io::ErrorKind::InvalidInput, err))?;
    tokio::time::timeout(CONTROL_IO_TIMEOUT, stream.write_all(&payload))
        .await
        .map_err(|_| control_timeout_error("writing control payload"))??;
    tokio::time::timeout(CONTROL_IO_TIMEOUT, stream.write_all(b"\n"))
        .await
        .map_err(|_| control_timeout_error("terminating control payload"))??;
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    let read = tokio::time::timeout(timeout, reader.read_line(&mut line))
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
mod tests;
