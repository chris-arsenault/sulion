use std::path::Path;
use std::time::Duration;

use anyhow::Context;
use chrono::Utc;
use uuid::Uuid;

use crate::git;

use super::git_ops::{
    branch_component, current_branch, dirty_files, git_branch_exists, merge_branch_no_edit,
    rev_parse, run_git_checked, unmerged_branch_commit_count,
};
use super::{validate_repo_name, DeleteWorkspaceOptions, WorkspaceManager, WorkspaceRecord};

/// Plan-managed worktree creation and integration into the canonical checkout.
impl WorkspaceManager {
    pub async fn create_plan_worktree_owned(
        &self,
        repo_name: &str,
        id: Uuid,
        plan_node_id: Uuid,
        node_id: Option<Uuid>,
    ) -> anyhow::Result<WorkspaceRecord> {
        validate_repo_name(repo_name)?;
        let repo_path = self.repos_root.join(repo_name);
        if !repo_path.is_dir() {
            anyhow::bail!("repo does not exist: {}", repo_path.display());
        }
        if !git::is_git_repo(&repo_path) {
            anyhow::bail!(
                "isolated workspace requires a git repo: {}",
                repo_path.display()
            );
        }

        let base_ref = current_branch(&repo_path)
            .await?
            .unwrap_or_else(|| "HEAD".to_string());
        self.create_worktree_from_ref_with_plan_owned(
            repo_name,
            id,
            &base_ref,
            &base_ref,
            "sulion/plan",
            Some(plan_node_id),
            node_id,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn create_worktree_from_ref_with_plan_owned(
        &self,
        repo_name: &str,
        id: Uuid,
        base_ref: &str,
        merge_target: &str,
        branch_prefix: &str,
        plan_node_id: Option<Uuid>,
        node_id: Option<Uuid>,
    ) -> anyhow::Result<WorkspaceRecord> {
        validate_repo_name(repo_name)?;
        let repo_path = self.repos_root.join(repo_name);
        if !repo_path.is_dir() {
            anyhow::bail!("repo does not exist: {}", repo_path.display());
        }
        if !git::is_git_repo(&repo_path) {
            anyhow::bail!(
                "isolated workspace requires a git repo: {}",
                repo_path.display()
            );
        }

        let base_sha = rev_parse(&repo_path, base_ref)
            .await
            .with_context(|| format!("resolve base ref `{base_ref}` in {repo_name}"))?;
        let short = id.simple().to_string();
        let short = &short[..12];
        let branch_name = format!("{branch_prefix}/{}/{}", branch_component(repo_name), short);
        let workspace_path = self.workspaces_root.join(repo_name).join(id.to_string());
        if workspace_path.exists() {
            anyhow::bail!(
                "workspace path already exists: {}",
                workspace_path.display()
            );
        }
        if let Some(parent) = workspace_path.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .with_context(|| format!("create workspace parent {}", parent.display()))?;
        }

        run_git_checked(
            &repo_path,
            &[
                "worktree",
                "add",
                "-b",
                &branch_name,
                workspace_path.to_string_lossy().as_ref(),
                &base_sha,
            ],
        )
        .await
        .with_context(|| format!("create git worktree {}", workspace_path.display()))?;

        let inserted = sqlx::query(
            "INSERT INTO workspaces \
                (id, repo_name, kind, path, branch_name, base_ref, base_sha, merge_target, \
                 state, next_status_at, created_at, updated_at, node_id, plan_node_id) \
             VALUES ($1, $2, 'worktree', $3, $4, $5, $6, $7, 'active', NOW(), NOW(), NOW(), $8, $9)",
        )
        .bind(id)
        .bind(repo_name)
        .bind(workspace_path.to_string_lossy().as_ref())
        .bind(&branch_name)
        .bind(base_ref)
        .bind(&base_sha)
        .bind(merge_target)
        .bind(node_id)
        .bind(plan_node_id)
        .execute(&self.pool)
        .await;

        if let Err(err) = inserted {
            let ws_str = workspace_path.to_string_lossy().into_owned();
            let _ = run_git_checked(&repo_path, &["worktree", "remove", "--force", &ws_str]).await;
            let _ = run_git_checked(&repo_path, &["branch", "-D", &branch_name]).await;
            return Err(err).with_context(|| format!("insert worktree workspace for {repo_name}"));
        }

        self.load_workspace(id).await
    }

    /// Safely integrates a plan-managed worktree branch into the canonical
    /// checkout's target branch, aborting cleanly on conflict and auto-deleting
    /// the worktree and temporary branch on a clean merge.
    pub async fn integrate_plan_worktree(
        &self,
        workspace_id: Uuid,
    ) -> anyhow::Result<crate::node_runtime::PlanIntegrateResponse> {
        let workspace = self.load_workspace(workspace_id).await?;
        if workspace.kind != "worktree" {
            anyhow::bail!(
                "workspace {workspace_id} is not a worktree (kind={})",
                workspace.kind
            );
        }

        let active_sessions: (i64,) = sqlx::query_as(
            "SELECT COUNT(*) \
               FROM pty_sessions \
              WHERE workspace_id = $1 AND state IN ('live', 'orphaned')",
        )
        .bind(workspace_id)
        .fetch_one(&self.pool)
        .await
        .with_context(|| format!("count active sessions for workspace {workspace_id}"))?;
        if active_sessions.0 > 0 {
            anyhow::bail!(
                "workspace {workspace_id} still has {} live or orphaned session{}; stop or wait for it before integrating",
                active_sessions.0,
                if active_sessions.0 == 1 { "" } else { "s" }
            );
        }

        let worktree_branch = workspace
            .branch_name
            .as_deref()
            .filter(|b| !b.is_empty())
            .ok_or_else(|| anyhow::anyhow!("workspace {workspace_id} has no branch name"))?
            .to_string();

        let repo_path = self.repos_root.join(&workspace.repo_name);
        if !repo_path.is_dir() || !git::is_git_repo(&repo_path) {
            anyhow::bail!("canonical git repo does not exist: {}", repo_path.display());
        }
        if !workspace.path.is_dir() {
            anyhow::bail!(
                "worktree path does not exist on disk: {}",
                workspace.path.display()
            );
        }

        // 1. Verify worktree working tree is clean.
        let wt_dirty = dirty_files(&workspace.path).await?;
        if !wt_dirty.is_empty() {
            let preview = format_dirty_list(&wt_dirty);
            anyhow::bail!(
                "worktree {} has {} uncommitted change(s); commit or clean them before integrating:\n{preview}",
                workspace.path.display(),
                wt_dirty.len()
            );
        }

        // 2-4. Serialize canonical-checkout inspection, merge, and HEAD read
        // so concurrent integrations never collide on `.git/index.lock` or `MERGE_HEAD`.
        let (target_branch, merge_commit) = self
            .merge_plan_branch_locked(&repo_path, &workspace, &worktree_branch)
            .await?;

        let workspace_deleted = match self
            .delete_workspace(
                workspace_id,
                DeleteWorkspaceOptions {
                    force: true,
                    delete_branch: true,
                },
            )
            .await
        {
            Ok(()) => true,
            Err(err) => {
                tracing::warn!(
                    %workspace_id,
                    %worktree_branch,
                    %merge_commit,
                    %err,
                    "plan branch merged cleanly, but post-merge worktree cleanup failed"
                );
                false
            }
        };

        Ok(crate::node_runtime::PlanIntegrateResponse {
            merged_branch: worktree_branch,
            target_branch,
            merge_commit,
            workspace_deleted,
        })
    }

    async fn merge_plan_branch_locked(
        &self,
        repo_path: &Path,
        workspace: &WorkspaceRecord,
        worktree_branch: &str,
    ) -> anyhow::Result<(String, String)> {
        let _integrate_guard = self.integrate_lock.lock().await;

        // 2. Verify canonical checkout branch & clean working tree.
        let checked_out = current_branch(repo_path).await?.ok_or_else(|| {
            anyhow::anyhow!(
                "canonical checkout for {} is in detached HEAD state; check out a branch before integrating",
                workspace.repo_name
            )
        })?;
        let target_branch = workspace
            .merge_target
            .as_deref()
            .filter(|b| !b.is_empty() && *b != "HEAD")
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| checked_out.clone());
        if checked_out != target_branch {
            anyhow::bail!(
                "canonical checkout for {} is on branch '{checked_out}', expected merge target '{target_branch}'; switch branches before integrating",
                workspace.repo_name
            );
        }

        let main_dirty = dirty_files(repo_path).await?;
        if !main_dirty.is_empty() {
            let preview = format_dirty_list(&main_dirty);
            anyhow::bail!(
                "canonical checkout {} has {} uncommitted change(s); commit or stash them before integrating:\n{preview}",
                repo_path.display(),
                main_dirty.len()
            );
        }

        if !git_branch_exists(repo_path, worktree_branch).await? {
            anyhow::bail!(
                "worktree branch '{worktree_branch}' does not exist in {}",
                workspace.repo_name
            );
        }

        // 3. Merge into target branch (auto-aborts on conflict, leaving worktree intact).
        if let Err(err) = merge_branch_no_edit(repo_path, worktree_branch).await {
            anyhow::bail!(
                "merge conflict integrating branch '{worktree_branch}' into '{target_branch}'; merge aborted and worktree {} preserved for manual resolution:\n{err}",
                workspace.path.display()
            );
        }

        // 4. Record merge commit SHA while still holding the integration lock.
        let merge_commit = rev_parse(repo_path, "HEAD").await?;
        Ok((target_branch, merge_commit))
    }
}

/// Periodic cleanup of idle plan-managed worktrees.
impl WorkspaceManager {
    /// Sweeps idle plan-managed worktrees whose owning node is canceled/deleted
    /// or whose branch has zero unmerged commits against its merge target.
    pub async fn sweep_plan_worktrees_once(&self) -> anyhow::Result<usize> {
        self.sweep_plan_worktrees_with_grace(Duration::ZERO).await
    }

    pub(super) async fn sweep_plan_worktrees_with_grace(
        &self,
        min_unbound_age: Duration,
    ) -> anyhow::Result<usize> {
        let _lifecycle_guard = self.lifecycle_gate.read().await;
        let candidates: Vec<(Uuid, Option<String>)> = sqlx::query_as(
            "SELECT w.id, n.state AS node_state \
               FROM workspaces w \
               LEFT JOIN plan_nodes n ON n.id = w.plan_node_id \
              WHERE w.kind = 'worktree' \
                AND w.state <> 'deleted' \
                AND w.plan_node_id IS NOT NULL \
                AND NOT EXISTS ( \
                    SELECT 1 FROM pty_sessions p \
                     WHERE p.workspace_id = w.id \
                       AND p.state IN ('live', 'orphaned') \
                ) \
              ORDER BY w.created_at ASC",
        )
        .fetch_all(&self.pool)
        .await
        .context("query plan-managed worktree sweep candidates")?;

        let mut deleted = 0usize;
        for (workspace_id, node_state) in candidates {
            let workspace = match self.load_workspace(workspace_id).await {
                Ok(ws) => ws,
                Err(_) => continue,
            };
            let should_delete = match node_state.as_deref() {
                None | Some("canceled") => true,
                Some(_) => {
                    let age_secs = Utc::now()
                        .signed_duration_since(workspace.created_at)
                        .num_seconds()
                        .max(0) as u64;
                    if workspace.created_by_session_id.is_none()
                        && age_secs < min_unbound_age.as_secs()
                    {
                        false
                    } else {
                        self.plan_worktree_safe_to_autoclean(&workspace).await
                    }
                }
            };
            if !should_delete {
                continue;
            }
            match self
                .delete_workspace(
                    workspace_id,
                    DeleteWorkspaceOptions {
                        force: true,
                        delete_branch: true,
                    },
                )
                .await
            {
                Ok(()) => {
                    tracing::info!(
                        %workspace_id,
                        plan_node_id = ?workspace.plan_node_id,
                        branch = ?workspace.branch_name,
                        node_state = ?node_state,
                        "auto-cleaned plan-managed worktree"
                    );
                    deleted += 1;
                }
                Err(err) => {
                    tracing::warn!(
                        %workspace_id,
                        plan_node_id = ?workspace.plan_node_id,
                        %err,
                        "plan-managed worktree sweep delete failed"
                    );
                }
            }
        }
        Ok(deleted)
    }

    async fn plan_worktree_safe_to_autoclean(&self, workspace: &WorkspaceRecord) -> bool {
        let repo_path = self.repos_root.join(&workspace.repo_name);
        if !repo_path.is_dir() || !git::is_git_repo(&repo_path) {
            return false;
        }
        let Some(branch) = workspace.branch_name.as_deref().filter(|b| !b.is_empty()) else {
            return false;
        };
        let branch_exists = match git_branch_exists(&repo_path, branch).await {
            Ok(exists) => exists,
            Err(_) => return false,
        };
        if branch_exists {
            match unmerged_branch_commit_count(&repo_path, workspace, branch).await {
                Ok(0) => {}
                Ok(_) | Err(_) => return false,
            }
        }
        // Never auto-delete a non-canceled node's worktree that still has uncommitted
        // edits, even if the worker marked the node `done` before exiting.
        if workspace.path.is_dir() {
            match dirty_files(&workspace.path).await {
                Ok(dirty) if dirty.is_empty() => {}
                Ok(_) | Err(_) => return false,
            }
        }
        true
    }
}

fn format_dirty_list(dirty: &[String]) -> String {
    const MAX_PREVIEW: usize = 20;
    let mut lines: Vec<String> = dirty
        .iter()
        .take(MAX_PREVIEW)
        .map(|entry| format!("  {entry}"))
        .collect();
    if dirty.len() > MAX_PREVIEW {
        lines.push(format!("  ... and {} more", dirty.len() - MAX_PREVIEW));
    }
    lines.join("\n")
}
