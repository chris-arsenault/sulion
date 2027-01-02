//! `/api/sessions*` handlers — spawning, updating, deleting, and history
//! reads. Ambient session listing is owned by `/api/app-state`.

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::node_proxy;
use super::routes::{ApiError, ApiResult};
use super::session_launch::{
    protocol_working_dir, requested_workspace_mode, resolve_protocol_launch,
    validate_workspace_request,
};
use crate::agent::AgentType;
use crate::ingest::{
    load_session_events, resolve_session_target, CanonicalBlock, SessionEventFilter, SessionLookup,
};
use crate::node_protocol::NodeRequestKind;
use crate::node_runtime::{
    AgentRequest, ResourceRequest, SessionCreateRequest, SessionInputRequest,
    SessionMetaRepoRequest,
};
use crate::pty::{self, AgentRuntimeMetadata, PtyMetadata};
use crate::AppState;

#[derive(Serialize)]
pub(super) struct SessionView {
    id: Uuid,
    repo: String,
    working_dir: String,
    workspace: Option<SessionWorkspaceView>,
    meta_repo: Option<SessionMetaRepoView>,
    state: &'static str,
    created_at: chrono::DateTime<chrono::Utc>,
    ended_at: Option<chrono::DateTime<chrono::Utc>>,
    exit_code: Option<i32>,
    current_session_uuid: Option<Uuid>,
    current_session_agent: Option<String>,
    /// MAX(event.timestamp) for this session's current transcript session.
    /// Null means no events ingested yet. Used by the frontend's
    /// unread-dot indicator.
    last_event_at: Option<chrono::DateTime<chrono::Utc>>,
    /// User-facing label; overrides the uuid prefix in the sidebar.
    label: Option<String>,
    /// Pinned sessions float to the top of their repo group.
    pinned: bool,
    /// Palette-constrained colour tag name.
    color: Option<String>,
    headless: bool,
    spawned_by_pty_id: Option<Uuid>,
    dispatch_prompt: Option<String>,
    agent_runtime: AgentRuntimeView,
    agent_metadata: Option<AgentSessionMetadataView>,
    /// Number of `pending` entries in the session's future-prompts
    /// directory — powers the sidebar badge. Always 0 for sessions
    /// without a correlated transcript session_uuid.
    future_prompts_pending_count: u32,
}

#[derive(Serialize)]
pub(super) struct SessionWorkspaceView {
    id: Uuid,
    repo_name: String,
    kind: String,
    path: String,
    branch_name: Option<String>,
    base_ref: Option<String>,
    base_sha: Option<String>,
    merge_target: Option<String>,
}

#[derive(Serialize)]
pub(super) struct SessionMetaRepoView {
    id: Uuid,
    name: String,
}

#[derive(Serialize)]
pub(super) struct AgentRuntimeView {
    agent: Option<String>,
    state: String,
    started_at: Option<chrono::DateTime<chrono::Utc>>,
    ended_at: Option<chrono::DateTime<chrono::Utc>>,
    exit_code: Option<i32>,
}

impl From<AgentRuntimeMetadata> for AgentRuntimeView {
    fn from(runtime: AgentRuntimeMetadata) -> Self {
        Self {
            agent: runtime.agent,
            state: runtime.state,
            started_at: runtime.started_at,
            ended_at: runtime.ended_at,
            exit_code: runtime.exit_code,
        }
    }
}

#[derive(Serialize)]
pub(super) struct AgentSessionMetadataView {
    agent: String,
    model: Option<String>,
    model_provider: Option<String>,
    reasoning_effort: Option<String>,
    cli_version: Option<String>,
    cwd: Option<String>,
    model_context_window: Option<i64>,
    updated_at: chrono::DateTime<chrono::Utc>,
}

/// Allowed palette names for session colour tags. The backend rejects
/// anything outside this set so invalid strings don't sneak into the
/// UI and produce unstyled chips.
const COLOR_PALETTE: &[&str] = &[
    "amber", "emerald", "sky", "rose", "violet", "slate", "teal", "fuchsia",
];

impl From<PtyMetadata> for SessionView {
    fn from(m: PtyMetadata) -> Self {
        let state = match m.state {
            pty::PtyState::Live => "live",
            pty::PtyState::Dead => "dead",
            pty::PtyState::Deleted => "deleted",
            pty::PtyState::Orphaned => "orphaned",
        };
        Self {
            id: m.id,
            repo: m.repo,
            working_dir: m.working_dir.to_string_lossy().into_owned(),
            workspace: m.workspace.map(|workspace| SessionWorkspaceView {
                id: workspace.id,
                repo_name: workspace.repo_name,
                kind: workspace.kind,
                path: workspace.path.to_string_lossy().into_owned(),
                branch_name: workspace.branch_name,
                base_ref: workspace.base_ref,
                base_sha: workspace.base_sha,
                merge_target: workspace.merge_target,
            }),
            meta_repo: m.meta_repo.map(|group| SessionMetaRepoView {
                id: group.id,
                name: group.name,
            }),
            state,
            created_at: m.created_at,
            ended_at: m.ended_at,
            exit_code: m.exit_code,
            current_session_uuid: m.current_session_uuid,
            current_session_agent: m.current_session_agent,
            last_event_at: m.last_event_at,
            label: m.label,
            pinned: m.pinned,
            color: m.color,
            headless: m.headless,
            spawned_by_pty_id: m.spawned_by_pty_id,
            dispatch_prompt: m.dispatch_prompt,
            agent_runtime: AgentRuntimeView::from(m.agent_runtime),
            agent_metadata: None,
            future_prompts_pending_count: 0,
        }
    }
}

#[derive(Deserialize)]
pub(super) struct CreateSessionReq {
    #[serde(default)]
    pub(super) repo: Option<String>,
    #[serde(default)]
    pub(super) meta_repo_id: Option<Uuid>,
    pub(super) working_dir: Option<String>,
    #[serde(default)]
    pub(super) workspace_id: Option<Uuid>,
    #[serde(default)]
    pub(super) workspace_mode: Option<String>,
    #[serde(default)]
    pub(super) cols: Option<u16>,
    #[serde(default)]
    pub(super) rows: Option<u16>,
    /// If set, the shell boots straight into the agent-specific resume
    /// command and falls back to an interactive shell after.
    #[serde(default)]
    pub(super) resume_session_uuid: Option<Uuid>,
    #[serde(default)]
    pub(super) resume_agent: Option<String>,
    /// Alias for `resume_session_uuid`. No shipped frontend sends it — the
    /// resume hook sends the pair above — but a browser tab left open holds its
    /// JS indefinitely, so the reader stays until stale tabs are no longer a
    /// concern. Removing it also drops the agent inference in
    /// `resolve_protocol_launch` that exists only for callers of this field.
    #[serde(default)]
    pub(super) claude_resume_uuid: Option<Uuid>,
    /// Optional first-class agent to launch immediately in the new PTY.
    #[serde(default)]
    pub(super) launch_agent: Option<String>,
    /// Test-only scripted fixture. Rejected unless the backend was
    /// started with `SULION_ENABLE_E2E_FIXTURES=1`.
    #[serde(default)]
    pub(super) e2e_fixture: Option<String>,
}

pub(super) async fn create_session(
    State(state): State<Arc<AppState>>,
    Json(req): Json<CreateSessionReq>,
) -> ApiResult<(StatusCode, Json<SessionView>)> {
    create_session_on_node(&state, req).await
}

struct ResolvedSessionScope {
    meta_repo: Option<SessionMetaRepoRequest>,
    repo: String,
    additional_repos: Vec<String>,
    workspace_mode: String,
}

async fn create_session_on_node(
    state: &AppState,
    req: CreateSessionReq,
) -> ApiResult<(StatusCode, Json<SessionView>)> {
    let launch = resolve_protocol_launch(&req)?;
    if let crate::node_runtime::SessionLaunch::Agent {
        resume_session_uuid: Some(id),
        ..
    } = &launch
    {
        // A harness may resume a conversation before its first ingestion.
        // An existing record must belong to the personal history.
        let visible: Option<bool> = sqlx::query_scalar(
            "SELECT owner_visible(owner_id, 'personal') FROM claude_sessions WHERE session_uuid = $1"
        ).bind(id).fetch_optional(&state.pool).await?;
        if visible == Some(false) {
            return Err(ApiError::NotFound);
        }
    }
    let scope = resolve_session_scope(state, &req).await?;
    let working_dir = req
        .working_dir
        .as_deref()
        .map(|path| protocol_working_dir(&state.repos_root, &scope.repo, path))
        .transpose()?;
    let node_id = node_proxy::default_node(state).await?;
    let session_id = Uuid::new_v4();
    crate::tenant::reserve(&state.pool, session_id, "personal").await?;
    let request = SessionCreateRequest {
        session_id,
        allocated_workspace_id: Uuid::new_v4(),
        existing_workspace_id: req.workspace_id,
        repo: scope.repo,
        working_dir,
        workspace_mode: scope.workspace_mode,
        cols: req.cols.unwrap_or(120),
        rows: req.rows.unwrap_or(32),
        launch,
        meta_repo: scope.meta_repo,
        additional_repos: scope.additional_repos,
        plan_node_id: None,
        spawned_by_pty_id: None,
    };
    let result = node_proxy::request(
        state,
        node_id,
        NodeRequestKind::SessionCreate,
        serde_json::to_value(request).map_err(anyhow::Error::from)?,
    )
    .await?;
    let metadata: PtyMetadata = serde_json::from_value(result).map_err(anyhow::Error::from)?;
    Ok((StatusCode::CREATED, Json(SessionView::from(metadata))))
}

async fn resolve_session_scope(
    state: &AppState,
    req: &CreateSessionReq,
) -> ApiResult<ResolvedSessionScope> {
    let selector_count = usize::from(req.repo.is_some()) + usize::from(req.meta_repo_id.is_some());
    if selector_count != 1 {
        return Err(ApiError::BadRequest(
            "supply exactly one of repo or meta_repo_id".into(),
        ));
    }

    let workspace_mode = requested_workspace_mode(req).to_string();
    validate_workspace_request(req, &workspace_mode)?;
    if let Some(meta_repo_id) = req.meta_repo_id {
        return resolve_meta_repo_scope(state, req, meta_repo_id, workspace_mode).await;
    }

    let repo = req
        .repo
        .as_deref()
        .map(str::trim)
        .filter(|repo| !repo.is_empty())
        .ok_or_else(|| ApiError::BadRequest("repo must not be empty".into()))?;
    Ok(ResolvedSessionScope {
        meta_repo: None,
        repo: repo.to_string(),
        additional_repos: Vec::new(),
        workspace_mode,
    })
}

async fn resolve_meta_repo_scope(
    state: &AppState,
    req: &CreateSessionReq,
    meta_repo_id: Uuid,
    workspace_mode: String,
) -> ApiResult<ResolvedSessionScope> {
    if req.workspace_id.is_some() {
        return Err(ApiError::BadRequest(
            "workspace_id cannot be combined with meta_repo_id".into(),
        ));
    }
    if workspace_mode != "main" {
        return Err(ApiError::BadRequest(
            "meta-repository sessions use canonical repositories and require workspace_mode=main"
                .into(),
        ));
    }
    let group = crate::meta_repos::get(&state.pool, meta_repo_id).await?;
    if group.members.is_empty() {
        return Err(ApiError::BadRequest(
            "meta-repository needs at least one member before launching a session".into(),
        ));
    }
    let missing = group
        .members
        .iter()
        .filter(|member| !member.exists)
        .map(|member| member.repo_name.as_str())
        .collect::<Vec<_>>();
    if !missing.is_empty() {
        return Err(ApiError::BadRequest(format!(
            "meta-repository member is missing: {}",
            missing.join(", ")
        )));
    }
    let primary = group.primary_repo_name;
    let additional_repos = group
        .members
        .into_iter()
        .map(|member| member.repo_name)
        .filter(|repo| repo != &primary)
        .collect();
    Ok(ResolvedSessionScope {
        meta_repo: Some(SessionMetaRepoRequest {
            id: group.id,
            name: group.name,
        }),
        repo: primary,
        additional_repos,
        workspace_mode,
    })
}

#[derive(Deserialize)]
pub(super) struct StartAgentReq {
    agent: String,
}

pub(super) async fn start_session_agent(
    State(state): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    Json(req): Json<StartAgentReq>,
) -> ApiResult<StatusCode> {
    let agent = parse_launch_agent(&req.agent)?;
    let meta = pty::read_meta(&state.pool, id)
        .await?
        .ok_or(ApiError::NotFound)?;
    if meta.state != pty::PtyState::Live {
        return Err(ApiError::BadRequest("PTY session is not live".into()));
    }
    if matches!(meta.agent_runtime.state.as_str(), "starting" | "running") {
        return Err(ApiError::BadRequest(format!(
            "{} is already {}",
            meta.agent_runtime.agent.as_deref().unwrap_or("agent"),
            meta.agent_runtime.state,
        )));
    }

    let node_id = node_proxy::session_node(&state, id).await?;
    node_proxy::request(
        &state,
        node_id,
        NodeRequestKind::SessionAgentStart,
        serde_json::to_value(AgentRequest {
            session_id: id,
            agent: agent.as_str().into(),
        })
        .map_err(anyhow::Error::from)?,
    )
    .await?;
    Ok(StatusCode::ACCEPTED)
}

pub(super) async fn interrupt_session_agent(
    State(state): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    interrupt_agent(&state, id).await?;
    Ok(StatusCode::ACCEPTED)
}

/// Send the harness in a live PTY its interrupt key. Shared by the prompt
/// bar's Interrupt button and the model-switch guard.
pub(super) async fn interrupt_agent(state: &AppState, id: Uuid) -> ApiResult<()> {
    let meta = pty::read_meta(&state.pool, id)
        .await?
        .ok_or(ApiError::NotFound)?;
    if meta.state != pty::PtyState::Live {
        return Err(ApiError::BadRequest("PTY session is not live".into()));
    }
    if !matches!(meta.agent_runtime.state.as_str(), "starting" | "running") {
        return Err(ApiError::BadRequest("agent is not running".into()));
    }
    let node_id = node_proxy::session_node(state, id).await?;
    node_proxy::request(
        state,
        node_id,
        NodeRequestKind::SessionAgentInterrupt,
        serde_json::to_value(ResourceRequest { id }).map_err(anyhow::Error::from)?,
    )
    .await?;
    Ok(())
}

#[derive(Deserialize)]
pub(super) struct PromptReq {
    text: String,
    /// Send even though the prompt gate says the harness cannot take a
    /// prompt right now. The UI offers this for a launch whose session
    /// hook silently failed; the submission is still recorded.
    #[serde(default)]
    force: bool,
}

pub(super) async fn send_session_prompt(
    State(state): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    Json(req): Json<PromptReq>,
) -> ApiResult<StatusCode> {
    if req.text.trim().is_empty() {
        return Err(ApiError::BadRequest("prompt text must not be empty".into()));
    }
    let meta = pty::read_meta(&state.pool, id)
        .await?
        .ok_or(ApiError::NotFound)?;
    if meta.state != pty::PtyState::Live {
        return Err(ApiError::BadRequest("PTY session is not live".into()));
    }
    if meta.agent_runtime.state != "running" {
        return Err(ApiError::BadRequest("agent is not running".into()));
    }
    let gate = crate::submitted_prompts::prompt_gate(&state.pool, id)
        .await
        .map_err(ApiError::Internal)?;
    if let Some(gate) = gate.filter(|_| !req.force) {
        return Err(ApiError::BadRequest(format!(
            "prompt not sent: {}",
            gate.describe()
        )));
    }
    // The row exists before any byte reaches the PTY: if the harness eats
    // the text, this is the only copy.
    let record_id = crate::submitted_prompts::record(
        &state.pool,
        id,
        meta.agent_runtime.agent.as_deref(),
        &req.text,
        req.force,
    )
    .await
    .map_err(ApiError::Internal)?;
    if let Err(err) = deliver_prompt(&state, id, &req.text).await {
        let message = err.to_string();
        if let Err(mark_err) =
            crate::submitted_prompts::mark_delivery_error(&state.pool, record_id, &message).await
        {
            tracing::warn!(
                error = format!("{mark_err:#}"),
                "could not record prompt delivery error"
            );
        }
        return Err(err);
    }
    crate::activity::set(
        &state.pool,
        id,
        crate::activity::ActivityState::Working,
        Some(&req.text),
        None,
        "user",
        "explicit",
    )
    .await
    .map_err(ApiError::Internal)?;
    Ok(StatusCode::ACCEPTED)
}

pub(super) async fn delete_session(
    State(state): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    let (node_id, session_state): (Option<Uuid>, String) =
        sqlx::query_as("SELECT node_id, state FROM pty_sessions WHERE id = $1")
            .bind(id)
            .fetch_optional(&state.pool)
            .await?
            .ok_or(ApiError::NotFound)?;
    // Forward only when the owning node is connected and can reap the
    // process. Husks — orphaned or ended sessions, including rows from
    // the legacy local runtime or a node identity that no longer exists
    // — have no process anywhere, and refusing to delete them strands
    // them in the sidebar forever (the resume flow deletes the husk it
    // replaces).
    match node_id {
        Some(node_id) if state.node_control.is_connected(node_id).await => {
            node_proxy::request(
                &state,
                node_id,
                NodeRequestKind::SessionDelete,
                serde_json::to_value(ResourceRequest { id }).map_err(anyhow::Error::from)?,
            )
            .await?;
            return Ok(StatusCode::NO_CONTENT);
        }
        _ if session_state == "live" => {
            return Err(ApiError::Unavailable(
                "session's development node is not connected".into(),
            ));
        }
        _ => {}
    }
    state.pty.delete(id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Moves a session's shell onto the current toolset. Forward-only: unlike
/// delete there is no husk fallback, because an upgrade without a live
/// process is meaningless.
pub(super) async fn upgrade_session(
    State(state): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    let (node_id, session_state): (Option<Uuid>, String) =
        sqlx::query_as("SELECT node_id, state FROM pty_sessions WHERE id = $1")
            .bind(id)
            .fetch_optional(&state.pool)
            .await?
            .ok_or(ApiError::NotFound)?;
    if session_state != "live" {
        return Err(ApiError::BadRequest(
            "only live sessions can be upgraded".into(),
        ));
    }
    let Some(node_id) = node_id else {
        return Err(ApiError::Unavailable(
            "session has no development node".into(),
        ));
    };
    if !state.node_control.is_connected(node_id).await {
        return Err(ApiError::Unavailable(
            "session's development node is not connected".into(),
        ));
    }
    node_proxy::request(
        &state,
        node_id,
        NodeRequestKind::SessionUpgrade,
        serde_json::to_value(ResourceRequest { id }).map_err(anyhow::Error::from)?,
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub(super) struct PatchSessionReq {
    /// Set the label. Empty string clears. Null/absent = no change.
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    pinned: Option<bool>,
    /// One of COLOR_PALETTE names, or empty string to clear. Null =
    /// no change.
    #[serde(default)]
    color: Option<String>,
}

pub(super) async fn patch_session(
    State(state): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    Json(req): Json<PatchSessionReq>,
) -> ApiResult<StatusCode> {
    if let Some(name) = &req.color {
        if !name.is_empty() && !COLOR_PALETTE.contains(&name.as_str()) {
            return Err(ApiError::BadRequest(format!(
                "color must be one of: {}",
                COLOR_PALETTE.join(", "),
            )));
        }
    }
    if let Some(label) = &req.label {
        if label.len() > 100 {
            return Err(ApiError::BadRequest(
                "label must be 100 characters or fewer".into(),
            ));
        }
    }
    state
        .pty
        .update_metadata(id, req.label.map(Some), req.pinned, req.color.map(Some))
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub(super) struct HistoryQuery {
    #[serde(default)]
    after: Option<i64>,
    #[serde(default)]
    limit: Option<i64>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    session: Option<Uuid>,
    #[serde(default)]
    claude_session: Option<Uuid>,
}

#[derive(Serialize)]
pub(super) struct EventView {
    byte_offset: i64,
    timestamp: chrono::DateTime<chrono::Utc>,
    kind: String,
    agent: String,
    speaker: Option<String>,
    content_kind: Option<String>,
    event_uuid: Option<String>,
    parent_event_uuid: Option<String>,
    related_tool_use_id: Option<String>,
    is_sidechain: bool,
    is_meta: bool,
    subtype: Option<String>,
    /// Canonical content blocks, agent-agnostic. Empty for unparsable
    /// events or those still waiting on the startup backfill.
    blocks: Vec<CanonicalBlock>,
}

#[derive(Serialize)]
pub(super) struct HistoryResponse {
    session_uuid: Option<Uuid>,
    session_agent: Option<String>,
    events: Vec<EventView>,
    next_after: Option<i64>,
}

pub(super) async fn require_personal_terminal(state: &AppState, id: Uuid) -> ApiResult<()> {
    if matches!(
        resolve_session_target(&state.pool, id, None).await?,
        SessionLookup::MissingPty
    ) {
        return Err(ApiError::NotFound);
    }
    Ok(())
}

pub(super) async fn session_history(
    State(state): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    Query(q): Query<HistoryQuery>,
) -> ApiResult<Json<HistoryResponse>> {
    let resolved = resolve_session_target(&state.pool, id, q.session.or(q.claude_session)).await?;

    let resolved = match resolved {
        SessionLookup::Resolved(resolved) => resolved,
        SessionLookup::NoSession => {
            return Ok(Json(HistoryResponse {
                session_uuid: None,
                session_agent: None,
                events: Vec::new(),
                next_after: None,
            }));
        }
        SessionLookup::MissingPty => return Err(ApiError::NotFound),
    };
    let events = load_session_events(
        &state.pool,
        resolved.session_uuid,
        &SessionEventFilter {
            after: q.after,
            limit: Some(q.limit.unwrap_or(5000)),
            kind: q.kind.clone(),
        },
    )
    .await?;

    let next_after = events.last().map(|event| event.byte_offset);

    let events = events
        .into_iter()
        .map(|event| EventView {
            byte_offset: event.byte_offset,
            timestamp: event.timestamp,
            kind: event.kind,
            agent: event.agent,
            speaker: event.speaker,
            content_kind: event.content_kind,
            event_uuid: event.event_uuid,
            parent_event_uuid: event.parent_event_uuid,
            related_tool_use_id: event.related_tool_use_id,
            is_sidechain: event.is_sidechain,
            is_meta: event.is_meta,
            subtype: event.subtype,
            blocks: event.blocks,
        })
        .collect();

    Ok(Json(HistoryResponse {
        session_uuid: Some(resolved.session_uuid),
        session_agent: resolved.session_agent,
        events,
        next_after,
    }))
}

pub(super) async fn drop_session_ws(
    State(state): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    if !crate::e2e::fixtures_enabled() {
        return Err(ApiError::NotFound);
    }
    if state.ws_test_hooks.drop_live_ws(id).await {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::NotFound)
    }
}

pub(super) fn parse_launch_agent(raw: &str) -> ApiResult<AgentType> {
    AgentType::parse(raw.trim()).map_err(|_| {
        ApiError::BadRequest("agent must be one of: claude, codex, fugu, antigravity".to_string())
    })
}

const AGENT_PROMPT_SUBMIT_DELAY_MS: u64 = 50;

async fn deliver_prompt(state: &AppState, id: Uuid, text: &str) -> ApiResult<()> {
    let node_id = node_proxy::session_node(state, id).await?;
    for (index, chunk) in prompt_input_chunks(text).into_iter().enumerate() {
        if index > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(
                AGENT_PROMPT_SUBMIT_DELAY_MS,
            ))
            .await;
        }
        node_proxy::request(
            state,
            node_id,
            NodeRequestKind::SessionInput,
            serde_json::to_value(SessionInputRequest::from_bytes(id, &chunk))
                .map_err(anyhow::Error::from)?,
        )
        .await?;
    }
    Ok(())
}

fn prompt_input_chunks(text: &str) -> Vec<Vec<u8>> {
    let normalized = text
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .trim_end_matches('\n')
        .replace('\n', "\r")
        .to_string();
    let prompt = format!("\x1b[200~{normalized}\x1b[201~").into_bytes();
    vec![prompt, agent_submit_input()]
}

fn agent_submit_input() -> Vec<u8> {
    b"\r".to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_input_pastes_single_line_before_enter() {
        assert_eq!(
            prompt_input_chunks("hello"),
            vec![b"\x1b[200~hello\x1b[201~".to_vec(), b"\r".to_vec()]
        );
    }

    #[test]
    fn prompt_input_strips_trailing_textarea_newline_before_enter() {
        assert_eq!(
            prompt_input_chunks("hello\n"),
            vec![b"\x1b[200~hello\x1b[201~".to_vec(), b"\r".to_vec()],
        );
        assert_eq!(
            prompt_input_chunks("hello\r\n"),
            vec![b"\x1b[200~hello\x1b[201~".to_vec(), b"\r".to_vec()],
        );
    }

    #[test]
    fn prompt_input_normalizes_multiline_text_for_terminal_paste() {
        assert_eq!(
            prompt_input_chunks("hello\r\nworld\n"),
            vec![b"\x1b[200~hello\rworld\x1b[201~".to_vec(), b"\r".to_vec()],
        );
    }
}
