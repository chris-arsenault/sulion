//! Machine-local development runtime.
//!
//! This module is the ownership boundary behind the development-node
//! protocol. It is deliberately usable by both the extracted `sulion-node`
//! process and the transitional in-memory transport: API handlers never need
//! a repo path or PTY handle when node mode is enabled.

use std::path::PathBuf;

use base64::Engine;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::node_protocol::{NodeRequestKind, RequestResultPayload};
use crate::worktree::{DeleteWorkspaceOptions, WorkspaceRecord};

const RAW_FILE_MAX_BYTES: usize = 25 * 1024 * 1024;

use super::*;

impl NodeRuntime {
    pub async fn execute_request(
        &self,
        kind: NodeRequestKind,
        request: Value,
    ) -> RequestResultPayload {
        request_result(kind, self.execute_request_inner(kind, request).await)
    }

    async fn execute_request_inner(
        &self,
        kind: NodeRequestKind,
        request: Value,
    ) -> Result<Value, RuntimeError> {
        match kind {
            NodeRequestKind::UploadImport => self.install_upload(decode(request)?).await,
            NodeRequestKind::DevServers => dev_servers(request).await,
            NodeRequestKind::DataSet => self.data_set(request).await,
            NodeRequestKind::MaintenanceTick => {
                let prepared = crate::maintenance::scheduler::prepare(
                    self.pool.clone(),
                    self.repos_root.clone(),
                    self.workspace_state.clone(),
                    self.pty.clone(),
                    self.node_id,
                    decode(request)?,
                )
                .await?;
                value(prepared)
            }
            NodeRequestKind::ProbeEcho => Ok(json!({ "echo": request })),
            NodeRequestKind::SessionCreate => self.execute_session_request(kind, request).await,
            NodeRequestKind::SessionAgentInterrupt
            | NodeRequestKind::SessionAgentStart
            | NodeRequestKind::SessionDelete
            | NodeRequestKind::SessionUpgrade
            | NodeRequestKind::SessionInput
            | NodeRequestKind::SessionResize => self.execute_session_request(kind, request).await,
            NodeRequestKind::RepoCreate => {
                let _lifecycle_guard = self.repo_lifecycle_gate.write().await;
                self.execute_repo_request(kind, request).await
            }
            NodeRequestKind::RepoDelete | NodeRequestKind::RepoRename => {
                self.execute_repo_request(kind, request).await
            }
            NodeRequestKind::RepoDiff
            | NodeRequestKind::RepoDirtyPaths
            | NodeRequestKind::RepoFilePreview
            | NodeRequestKind::RepoFileRaw
            | NodeRequestKind::RepoFiles
            | NodeRequestKind::RepoRefresh
            | NodeRequestKind::RepoStage
            | NodeRequestKind::RepoUpload => {
                let _lifecycle_guard = self.repo_lifecycle_gate.read().await;
                self.execute_repo_request(kind, request).await
            }
            NodeRequestKind::WorkspaceDelete
            | NodeRequestKind::WorkspaceDiff
            | NodeRequestKind::WorkspaceDirtyPaths
            | NodeRequestKind::WorkspaceFilePreview
            | NodeRequestKind::WorkspaceFileRaw
            | NodeRequestKind::WorkspaceFiles
            | NodeRequestKind::WorkspaceIntegrate
            | NodeRequestKind::WorkspaceRefresh
            | NodeRequestKind::WorkspaceStage
            | NodeRequestKind::WorkspaceUpload => {
                let _lifecycle_guard = self.repo_lifecycle_gate.read().await;
                self.execute_workspace_request(kind, request).await
            }
            NodeRequestKind::BrainHarnessFiles => {
                let req: crate::brain::harness_files::ListHarnessFilesRequest = decode(request)?;
                let home = std::env::var_os("HOME")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from("/home/sulion"));
                let entries =
                    crate::brain::harness_files::discover_on_node(&home, &self.repos_root, &req)
                        .map_err(RuntimeError::Internal)?;
                Ok(serde_json::to_value(entries).map_err(|e| RuntimeError::Internal(e.into()))?)
            }
            NodeRequestKind::BrainHarnessFileWrite => {
                let req: crate::brain::harness_files::WriteHarnessFileRequest = decode(request)?;
                let home = std::env::var_os("HOME")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from("/home/sulion"));
                let res = crate::brain::harness_files::write_on_node(&home, &self.repos_root, &req)
                    .map_err(|err| RuntimeError::BadRequest(err.to_string()))?;
                Ok(serde_json::to_value(res).map_err(|e| RuntimeError::Internal(e.into()))?)
            }
        }
    }

    /// PTY lifecycle, agent control, input, and resize.
    async fn execute_session_request(
        &self,
        kind: NodeRequestKind,
        request: Value,
    ) -> Result<Value, RuntimeError> {
        match kind {
            NodeRequestKind::SessionCreate => {
                let request: SessionCreateRequest = decode(request)?;
                if let SessionLaunch::Background { job } = &request.launch {
                    return self.run_background(&request, job).await;
                }
                let _guard = self.repo_lifecycle_gate.read().await;
                value(self.create_session(request).await?)
            }
            NodeRequestKind::SessionDelete => {
                let request: ResourceRequest = decode(request)?;
                self.pty.delete(request.id).await?;
                Ok(Value::Null)
            }
            NodeRequestKind::SessionUpgrade => {
                let request: ResourceRequest = decode(request)?;
                let session = crate::pty::read_meta(&self.pool, request.id).await?;
                let (shell, args, agent) =
                    self.resolve_launch(request.id, &upgrade_launch(session.as_ref()))?;
                // Refusals ("already on the current toolset", "not live")
                // are caller-actionable, not node malfunctions.
                value(
                    self.pty
                        .upgrade(
                            request.id,
                            Some(self.node_id),
                            Some(self.boot_id),
                            crate::pty::UpgradeLaunch { shell, args, agent },
                        )
                        .await
                        .map_err(|err| RuntimeError::BadRequest(err.to_string()))?,
                )
            }
            NodeRequestKind::SessionAgentStart => {
                let request: AgentRequest = decode(request)?;
                let agent = parse_agent(&request.agent)?;
                self.pty
                    .mark_agent_starting(request.session_id, agent.as_str())
                    .await?;
                self.pty
                    .send_input(
                        request.session_id,
                        format!("{}\r", agent_launch_command(agent, None, false)).into_bytes(),
                    )
                    .await?;
                Ok(Value::Null)
            }
            NodeRequestKind::SessionAgentInterrupt => {
                let request: ResourceRequest = decode(request)?;
                self.pty.send_input(request.id, b"\x1b".to_vec()).await?;
                Ok(Value::Null)
            }
            NodeRequestKind::SessionInput => {
                let request: SessionInputRequest = decode(request)?;
                self.pty
                    .send_input(request.session_id, request.into_bytes()?)
                    .await?;
                Ok(Value::Null)
            }
            NodeRequestKind::SessionResize => {
                let request: SessionResizeRequest = decode(request)?;
                let session = self
                    .pty
                    .get(request.session_id)
                    .await
                    .ok_or_else(|| RuntimeError::NotFound("session is not live".into()))?;
                session
                    .resize(request.rows, request.cols)
                    .await
                    .map_err(|_| RuntimeError::NotFound("session is not live".into()))?;
                Ok(Value::Null)
            }
            // Unreachable through `execute_request_inner`, which routes by
            // the same grouping. A refusal rather than a panic, so a kind
            // added to only one of the two places cannot crash a node.
            _ => Err(RuntimeError::BadRequest(format!(
                "request {kind:?} is not handled here"
            ))),
        }
    }
}

/// Repository and worktree lifecycle and file access request handlers.
impl NodeRuntime {
    /// Repository creation, rename, delete, and file access.
    async fn execute_repo_request(
        &self,
        kind: NodeRequestKind,
        request: Value,
    ) -> Result<Value, RuntimeError> {
        match kind {
            NodeRequestKind::RepoCreate => {
                let request: RepoCreateRequest = decode(request)?;
                value(self.create_repo(request).await?)
            }
            NodeRequestKind::RepoRename => {
                let request: RepoRenameRequest = decode(request)?;
                crate::repo_lifecycle::rename_repo_runtime(
                    &self.pool,
                    &self.repos_root,
                    &self.repo_lifecycle_gate,
                    &request.old_name,
                    &request.new_name,
                )
                .await?;
                Ok(json!({
                    "name": request.new_name,
                    "path": self.repos_root.join(&request.new_name),
                }))
            }
            NodeRequestKind::RepoDelete => {
                let request: RepoDeleteRequest = decode(request)?;
                crate::repo_lifecycle::delete_repo_runtime(
                    &self.pool,
                    &self.repos_root,
                    &self.repo_lifecycle_gate,
                    &request.name,
                    request.force,
                )
                .await?;
                Ok(Value::Null)
            }
            NodeRequestKind::RepoRefresh => {
                let request: RepoPathRequest = decode(request)?;
                self.repo_root(&request.repo)?;
                self.repo_state.request_refresh(&request.repo).await?;
                Ok(Value::Null)
            }
            NodeRequestKind::RepoStage => {
                let request: RepoStageRequest = decode(request)?;
                let root = self.repo_root(&request.repo)?;
                crate::git::stage_path(root, request.change.path, request.change.stage).await?;
                self.repo_state.request_refresh(&request.repo).await?;
                Ok(Value::Null)
            }
            NodeRequestKind::RepoUpload => {
                let request: RepoUploadRequest = decode(request)?;
                let root = self.repo_root(&request.repo)?;
                let path = request.upload.path.clone();
                let bytes = request.upload.into_bytes()?;
                // Rejected paths (traversal, symlink escape) are the client's
                // fault, so they must not surface as a node malfunction.
                let written = crate::workspace::write_file(root, path, bytes.clone())
                    .await
                    .map_err(|err| RuntimeError::BadRequest(err.to_string()))?;
                self.repo_state.request_refresh(&request.repo).await?;
                Ok(json!({"path": written, "size": bytes.len()}))
            }
            NodeRequestKind::RepoFiles => {
                let request: RepoPathRequest = decode(request)?;
                let root = self.repo_root(&request.repo)?;
                let dirty = crate::repo_state::load_dirty_paths(&self.pool, &request.repo)
                    .await
                    .unwrap_or_else(|_| empty_repo_dirty(&request.repo));
                value(
                    crate::workspace::list_dir(
                        root,
                        request.path.unwrap_or_default(),
                        !request.all,
                        dirty.dirty_by_path,
                        dirty.diff_stats_by_path,
                    )
                    .await?,
                )
            }
            NodeRequestKind::RepoFilePreview => {
                let request: RepoPathRequest = decode(request)?;
                let path = required_path(request.path)?;
                value(
                    crate::file_preview::build_preview(self.repo_root(&request.repo)?, &path)
                        .await?,
                )
            }
            NodeRequestKind::RepoFileRaw => {
                let request: RepoPathRequest = decode(request)?;
                self.raw_file(self.repo_root(&request.repo)?, required_path(request.path)?)
                    .await
            }
            NodeRequestKind::RepoDiff => {
                let request: RepoPathRequest = decode(request)?;
                Ok(json!({
                    "diff": crate::git::read_diff(self.repo_root(&request.repo)?, request.path).await?
                }))
            }
            NodeRequestKind::RepoDirtyPaths => {
                let request: RepoPathRequest = decode(request)?;
                self.repo_root(&request.repo)?;
                value(crate::repo_state::load_dirty_paths(&self.pool, &request.repo).await?)
            }
            // Unreachable through `execute_request_inner`, which routes by
            // the same grouping. A refusal rather than a panic, so a kind
            // added to only one of the two places cannot crash a node.
            _ => Err(RuntimeError::BadRequest(format!(
                "request {kind:?} is not handled here"
            ))),
        }
    }

    /// Worktree lifecycle and file access.
    async fn execute_workspace_request(
        &self,
        kind: NodeRequestKind,
        request: Value,
    ) -> Result<Value, RuntimeError> {
        match kind {
            NodeRequestKind::WorkspaceDelete => {
                let request: (ResourceRequest, DeleteWorkspaceOptions) = decode(request)?;
                // Refusals here are things the caller can act on -- live
                // sessions, uncommitted work, unmerged commits -- so they are
                // bad requests, not node failures. The generic conversion would
                // report them as "development node unavailable".
                self.workspace_state
                    .delete_workspace(request.0.id, request.1)
                    .await
                    .map_err(|err| RuntimeError::BadRequest(err.to_string()))?;
                Ok(Value::Null)
            }
            NodeRequestKind::WorkspaceIntegrate => {
                let request: PlanIntegrateRequest = decode(request)?;
                let workspace = self.load_workspace(request.workspace_id).await?;
                if workspace.repo_name != request.repo_name {
                    return Err(RuntimeError::BadRequest(format!(
                        "workspace {} belongs to repo '{}', not '{}'",
                        request.workspace_id, workspace.repo_name, request.repo_name
                    )));
                }
                let result = self
                    .workspace_state
                    .integrate_plan_worktree(request.workspace_id)
                    .await
                    .map_err(|err| RuntimeError::BadRequest(err.to_string()))?;
                let _ = self.repo_state.request_refresh(&request.repo_name).await;
                value(result)
            }
            NodeRequestKind::WorkspaceRefresh => {
                let request: WorkspacePathRequest = decode(request)?;
                self.workspace_state
                    .load_workspace(request.workspace_id)
                    .await
                    .map_err(|_| RuntimeError::NotFound("workspace not found".into()))?;
                self.workspace_state
                    .request_refresh(request.workspace_id)
                    .await?;
                Ok(Value::Null)
            }
            NodeRequestKind::WorkspaceStage => {
                let request: WorkspaceStageRequest = decode(request)?;
                let workspace = self.load_workspace(request.workspace_id).await?;
                crate::git::stage_path(workspace.path, request.change.path, request.change.stage)
                    .await?;
                self.workspace_state
                    .request_refresh(request.workspace_id)
                    .await?;
                Ok(Value::Null)
            }
            NodeRequestKind::WorkspaceUpload => {
                let request: WorkspaceUploadRequest = decode(request)?;
                let workspace = self.load_workspace(request.workspace_id).await?;
                let path = request.upload.path.clone();
                let bytes = request.upload.into_bytes()?;
                let written = crate::workspace::write_file(workspace.path, path, bytes.clone())
                    .await
                    .map_err(|err| RuntimeError::BadRequest(err.to_string()))?;
                self.workspace_state
                    .request_refresh(request.workspace_id)
                    .await?;
                Ok(json!({"path": written, "size": bytes.len()}))
            }
            NodeRequestKind::WorkspaceFiles => {
                let request: WorkspacePathRequest = decode(request)?;
                let workspace = self.load_workspace(request.workspace_id).await?;
                let dirty =
                    crate::worktree::load_workspace_dirty_paths(&self.pool, request.workspace_id)
                        .await
                        .unwrap_or_else(|_| empty_workspace_dirty(request.workspace_id));
                value(
                    crate::workspace::list_dir(
                        workspace.path,
                        request.path.unwrap_or_default(),
                        !request.all,
                        dirty.dirty_by_path,
                        dirty.diff_stats_by_path,
                    )
                    .await?,
                )
            }
            NodeRequestKind::WorkspaceFilePreview => {
                let request: WorkspacePathRequest = decode(request)?;
                let workspace = self.load_workspace(request.workspace_id).await?;
                let path = required_path(request.path)?;
                value(crate::file_preview::build_preview(workspace.path, &path).await?)
            }
            NodeRequestKind::WorkspaceFileRaw => {
                let request: WorkspacePathRequest = decode(request)?;
                let workspace = self.load_workspace(request.workspace_id).await?;
                self.raw_file(workspace.path, required_path(request.path)?)
                    .await
            }
            NodeRequestKind::WorkspaceDiff => {
                let request: WorkspacePathRequest = decode(request)?;
                let workspace = self.load_workspace(request.workspace_id).await?;
                Ok(json!({
                    "diff": crate::git::read_diff(workspace.path, request.path).await?
                }))
            }
            NodeRequestKind::WorkspaceDirtyPaths => {
                let request: WorkspacePathRequest = decode(request)?;
                value(
                    crate::worktree::load_workspace_dirty_paths(&self.pool, request.workspace_id)
                        .await?,
                )
            }
            // Unreachable through `execute_request_inner`, which routes by
            // the same grouping. A refusal rather than a panic, so a kind
            // added to only one of the two places cannot crash a node.
            _ => Err(RuntimeError::BadRequest(format!(
                "request {kind:?} is not handled here"
            ))),
        }
    }
}

/// Path, record, and repository creation helpers shared by the request handlers above.
impl NodeRuntime {
    async fn create_repo(&self, request: RepoCreateRequest) -> Result<Value, RuntimeError> {
        validate_repo_name(&request.name)?;
        tokio::fs::create_dir_all(&self.repos_root).await?;
        let destination = self.repos_root.join(&request.name);
        if destination.exists() {
            return Err(RuntimeError::BadRequest("repo already exists".into()));
        }
        let output = if let Some(url) = request.git_url {
            tokio::process::Command::new("git")
                .arg("clone")
                .arg(url)
                .arg(&destination)
                .output()
                .await?
        } else {
            tokio::fs::create_dir_all(&destination).await?;
            tokio::process::Command::new("git")
                .arg("init")
                .arg(&destination)
                .output()
                .await?
        };
        if !output.status.success() {
            return Err(RuntimeError::BadRequest(
                String::from_utf8_lossy(&output.stderr).into_owned(),
            ));
        }
        self.repo_state
            .upsert_repo(&request.name, &destination)
            .await?;
        Ok(json!({"name": request.name, "path": destination}))
    }

    pub(super) fn repo_root(&self, name: &str) -> Result<PathBuf, RuntimeError> {
        validate_repo_name(name)?;
        let root = self.repos_root.join(name);
        if !root.is_dir() {
            return Err(RuntimeError::NotFound(format!("repo not found: {name}")));
        }
        Ok(root)
    }

    pub(super) async fn load_workspace(&self, id: Uuid) -> Result<WorkspaceRecord, RuntimeError> {
        self.workspace_state
            .load_workspace(id)
            .await
            .map_err(|_| RuntimeError::NotFound(format!("workspace not found: {id}")))
    }

    async fn raw_file(&self, root: PathBuf, path: String) -> Result<Value, RuntimeError> {
        // Three outcomes the caller must be able to tell apart. A rejected
        // path is the client's fault (400), an absent file is a miss (404),
        // and only a genuine read failure is the node's problem. Collapsing
        // any of them into the generic error reports it as "development node
        // unavailable" -- a 503 blaming the node for an ordinary request.
        let (absolute, _) = crate::workspace::resolve_in_repo(&root, &path)
            .map_err(|err| RuntimeError::BadRequest(err.to_string()))?;
        if !absolute.is_file() {
            return Err(RuntimeError::NotFound(format!("no such file: {path}")));
        }
        let bytes = tokio::fs::read(&absolute).await?;
        if bytes.len() > RAW_FILE_MAX_BYTES {
            return Err(RuntimeError::BadRequest(format!(
                "file exceeds {RAW_FILE_MAX_BYTES} bytes"
            )));
        }
        value(RawFileResponse {
            path,
            size: bytes.len(),
            data: base64::engine::general_purpose::STANDARD.encode(bytes),
        })
    }
}

async fn dev_servers(request: Value) -> Result<Value, RuntimeError> {
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::net::UnixStream;

    let mut socket = UnixStream::connect("/home/sulion/.local/share/sulion-dev.sock").await?;
    let mut message = request.to_string();
    message.push('\n');
    socket.write_all(message.as_bytes()).await?;
    let mut line = String::new();
    BufReader::new(socket.take(1024 * 1024))
        .read_line(&mut line)
        .await?;
    let result: Value = serde_json::from_str(&line).map_err(anyhow::Error::from)?;
    if let Some(error) = result["error"].as_str() {
        return Err(RuntimeError::BadRequest(error.into()));
    }
    Ok(result)
}
