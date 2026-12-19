//! Node-local maintenance worktree preparation, validation and push gate.
use std::path::{Path, PathBuf};

use std::sync::{Arc, LazyLock};
use std::time::Duration;

use anyhow::{bail, ensure, Context};

use serde_json::json;
use sqlx::postgres::PgAdvisoryLock;
use sqlx::Either;

use tokio::process::Command;
use uuid::Uuid;

use crate::db::Pool;
use crate::ingest::jobs;
use crate::notifications::{self, CreateNotification, NotificationSeverity};
use crate::pty::PtyManager;

use crate::worktree::{DeleteWorkspaceOptions, WorkspaceManager};

use super::eligibility::{
    is_breaker_tripped_for, is_repo_busy_with_human, pushes_last_24h, DAILY_PUSH_CAP,
};
use super::gate::{self, PushOutcome};
use super::report::RolloutDecision;
use super::BotKind;

static MAINTENANCE_LOCK: LazyLock<PgAdvisoryLock> =
    LazyLock::new(|| PgAdvisoryLock::new("sulion/maintenance/worker"));

const BOT_TIMEOUT: Duration = Duration::from_secs(40 * 60);

pub(super) const BOT_SYSTEM_PROMPT: &str = concat!(
    "You are an autonomous Sulion maintenance bot operating inside an isolated Git worktree ",
    "branched cleanly from origin/main.\n\n",
    "Use `sulion maintenance help` for the CLI report formats.\nRules:\n",
    "1. Call `sulion brain recall --tenant personal` for this repository first so you respect ",
    "project conventions and documented exceptions.\n",
    "2. Make minimal, clean, well-verified edits only for the requested maintenance task.\n",
    "3. NEVER weaken tests or lints (no #[ignore], no .skip, no `|| true`, no deleting tests), ",
    "NEVER modify database migrations, NEVER modify IAM/security/destroy Terraform blocks, and ",
    "NEVER commit secrets or .env files. Sulion's mechanical push gate will block any such diff.\n",
    "4. Do NOT run raw `git push` (direct pushes are disabled). After committing cleanly (clean ",
    "`git status`), run the repository's real local validation commands (e.g. `Makefile` targets, ",
    "`cargo test`, `cargo clippy`, `pnpm test`, `pnpm typecheck`), call `sulion maintenance ",
    "report-validation` with the EXACT 40-char `git rev-parse HEAD` SHA and `passed: true`, and ",
    "then run `sulion maintenance push` (up to 3 pushes per run).\n",
    "5. After `sulion maintenance push` succeeds, monitor the remote GitHub Actions CI run for ",
    "your pushed commit (`with-cred -- gh run list --commit <sha> --limit 5` and ",
    "`with-cred -- gh run watch <id> --exit-status`). If CI fails, inspect the failure logs ",
    "(`with-cred -- gh run view <id> --log-failed`), fix the root cause in this worktree, commit, ",
    "validate, call `sulion maintenance push` again, and verify CI passes before finishing.\n",
    "6. Always call `sulion maintenance record-summary` before finishing.\n",
    "7. If a task requires a human product/architecture decision, a breaking major upgrade that ",
    "cannot be safely migrated, missing logs, expired secrets/credentials, infrastructure ",
    "outages, or CI still fails after exhausting your 3 pushes, do NOT force a hacky commit: ",
    "call `sulion maintenance request-attention` with a clear, concise summary and exit cleanly ",
    "so Sulion preserves the worktree and notifies the user."
);

#[derive(Debug, Clone)]
pub struct RunSpec {
    pub bot_kind: BotKind,
    pub repo_name: String,
    pub trigger_reason: String,
    pub trigger_key: String,
    pub brief: String,
    pub dedupe_key: String,
    pub run_url: Option<String>,
    pub brain_memory_id: Option<Uuid>,
}

#[derive(Debug, Clone)]
pub struct RunOutcome {
    pub run_id: Uuid,
    pub status: String,
    pub pushed_sha: Option<String>,
    pub workspace_id: Option<Uuid>,
    pub session_uuid: Uuid,
    pub blocked_reason: Option<String>,
    pub summary: Option<String>,
    pub rollout_decision: Option<RolloutDecision>,
}

#[derive(Clone)]
pub struct MaintenanceRunner {
    pool: Pool,
    repos_root: PathBuf,
    workspace_state: Arc<WorkspaceManager>,
    pty: Arc<PtyManager>,
    node_id: Uuid,
    prepared:
        Arc<tokio::sync::Mutex<Option<tokio::sync::oneshot::Sender<super::scheduler::Prepared>>>>,
}

impl MaintenanceRunner {
    pub(super) fn new(
        pool: Pool,
        repos_root: PathBuf,
        workspace_state: Arc<WorkspaceManager>,
        pty: Arc<PtyManager>,
        node_id: Uuid,
        prepared: tokio::sync::oneshot::Sender<super::scheduler::Prepared>,
    ) -> Self {
        Self {
            pool,
            repos_root,
            workspace_state,
            pty,
            node_id,
            prepared: Arc::new(tokio::sync::Mutex::new(Some(prepared))),
        }
    }
    pub fn pool(&self) -> &Pool {
        &self.pool
    }

    pub fn repos_root(&self) -> &Path {
        &self.repos_root
    }

    /// Executes one maintenance run under the cluster-wide worker advisory lock.
    /// Returns `Ok(None)` if another maintenance run holds the lock, if a human
    /// PTY is active on the repo, if the repo breaker is open, or if the daily
    /// push budget is exhausted.
    pub async fn execute(&self, spec: RunSpec) -> anyhow::Result<Option<RunOutcome>> {
        let Either::Left(guard) = MAINTENANCE_LOCK
            .try_acquire(self.pool.acquire().await?)
            .await?
        else {
            return Ok(None);
        };
        let result = self.execute_locked(spec).await;
        let _ = guard.release_now().await;
        result
    }

    async fn execute_locked(&self, spec: RunSpec) -> anyhow::Result<Option<RunOutcome>> {
        if is_repo_busy_with_human(&self.pool, &spec.repo_name).await? {
            tracing::info!(repo = %spec.repo_name, bot = spec.bot_kind.as_str(), "skipping maintenance: live human PTY active");
            return Ok(None);
        }
        if let Some(reason) =
            is_breaker_tripped_for(&self.pool, &spec.repo_name, spec.bot_kind.as_str()).await?
        {
            tracing::info!(repo = %spec.repo_name, bot = spec.bot_kind.as_str(), %reason, "skipping maintenance: circuit breaker tripped");
            return Ok(None);
        }
        if pushes_last_24h(&self.pool).await? >= DAILY_PUSH_CAP {
            tracing::info!(
                cap = DAILY_PUSH_CAP,
                "skipping maintenance: daily push cap reached"
            );
            return Ok(None);
        }

        let canonical_repo = self.repos_root.join(&spec.repo_name);
        fetch_origin_main(&canonical_repo).await?;

        let run_id = Uuid::new_v4();
        let workspace_id = Uuid::new_v4();
        let workspace = self
            .workspace_state
            .create_worktree_from_ref_owned(
                &spec.repo_name,
                workspace_id,
                "origin/main",
                "main",
                "sulion/maint",
                Some(self.node_id),
            )
            .await?;
        let base_sha = workspace
            .base_sha
            .clone()
            .context("maintenance worktree missing base_sha")?;

        let job_name = format!("maintenance-{}", spec.bot_kind.as_str());
        let job = jobs::start(
            &self.pool,
            &job_name,
            &format!("{} ({})", spec.bot_kind.as_str(), spec.repo_name),
            "runs",
            Some(1),
        )
        .await?;
        let session_uuid = crate::background::register(&self.pool, job.id(), "maintenance").await?;

        sqlx::query(
            "INSERT INTO maintenance_runs (
                 id, bot_kind, repo_name, trigger_reason, trigger_key,
                 workspace_id, cognition_session_uuid, job_id, status, base_sha,
                 actions_run_url
             )
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'running', $9, $10)",
        )
        .bind(run_id)
        .bind(spec.bot_kind.as_str())
        .bind(&spec.repo_name)
        .bind(&spec.trigger_reason)
        .bind(&spec.trigger_key)
        .bind(workspace.id)
        .bind(session_uuid)
        .bind(job.id())
        .bind(&base_sha)
        .bind(&spec.run_url)
        .execute(&self.pool)
        .await?;

        let outcome = self
            .run_agent_and_gate(
                run_id,
                session_uuid,
                &spec,
                &workspace.path,
                workspace.id,
                &base_sha,
            )
            .await;

        match outcome {
            Ok(res) => {
                job.complete().await;
                Ok(Some(res))
            }
            Err(err) => {
                self.record_run_failure(run_id, session_uuid, workspace.id, &spec, &err)
                    .await;
                job.fail(&format!("{err:#}")).await;
                Err(err)
            }
        }
    }
}

impl MaintenanceRunner {
    async fn record_run_failure(
        &self,
        run_id: Uuid,
        session_uuid: Uuid,
        workspace_id: Uuid,
        spec: &RunSpec,
        err: &anyhow::Error,
    ) {
        let err_msg = format!("{err:#}");
        sqlx::query(
            "UPDATE maintenance_runs
                SET status = 'failed',
                    blocked_reason = $2,
                    finished_at = NOW()
              WHERE id = $1",
        )
        .bind(run_id)
        .bind(&err_msg)
        .execute(&self.pool)
        .await
        .ok();
        let _ = notifications::create_or_update(
            &self.pool,
            CreateNotification {
                kind: format!("{}_failed", spec.bot_kind.as_str()),
                severity: NotificationSeverity::Warning,
                repo_name: Some(spec.repo_name.clone()),
                workspace_id: Some(workspace_id),
                session_uuid: Some(session_uuid),
                run_url: spec.run_url.clone(),
                brain_memory_id: spec.brain_memory_id,
                title: format!(
                    "Maintenance bot failed on {} ({})",
                    spec.repo_name,
                    spec.bot_kind.as_str()
                ),
                summary: err_msg,
                details_json: json!({
                    "run_id": run_id,
                    "bot_kind": spec.bot_kind.as_str(),
                }),
                dedupe_key: Some(spec.dedupe_key.clone()),
            },
        )
        .await;
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_agent_and_gate(
        &self,
        run_id: Uuid,
        session_uuid: Uuid,
        spec: &RunSpec,
        worktree_path: &Path,
        workspace_id: Uuid,
        base_sha: &str,
    ) -> anyhow::Result<RunOutcome> {
        self.prepared
            .lock()
            .await
            .take()
            .context("already prepared")?
            .send(super::scheduler::Prepared {
                session: session_uuid,
                workspace: workspace_id,
                repo: spec.repo_name.clone(),
                prompt: spec.brief.clone(),
            })
            .map_err(|_| anyhow::anyhow!("controller disconnected before launch"))?;
        let started = tokio::time::Instant::now();
        loop {
            let row: Option<(String, Option<i32>)> =
                sqlx::query_as("SELECT state,exit_code FROM pty_sessions WHERE id=$1")
                    .bind(session_uuid)
                    .fetch_optional(&self.pool)
                    .await?;
            match row {
                Some((state, code)) if state != "live" => {
                    ensure!(
                        state == "dead" && code == Some(0),
                        "maintenance session ended with {state} {code:?}"
                    );
                    break;
                }
                None if started.elapsed() > Duration::from_secs(60) => {
                    anyhow::bail!("controller did not launch maintenance session")
                }
                _ if started.elapsed() > BOT_TIMEOUT + Duration::from_secs(60) => {
                    self.pty.delete(session_uuid).await?;
                    anyhow::bail!("maintenance session timed out");
                }
                _ => tokio::time::sleep(Duration::from_secs(1)).await,
            }
        }
        let (pushed_sha, sqlx::types::Json(telemetry)) =
            sqlx::query_as::<
                _,
                (
                    Option<String>,
                    sqlx::types::Json<super::report::RunTelemetry>,
                ),
            >("SELECT pushed_sha, details_json FROM maintenance_runs WHERE id=$1")
            .bind(run_id)
            .fetch_one(&self.pool)
            .await?;
        if let Some(attention) = telemetry.attention.clone() {
            return self
                .finalize_attention(
                    run_id,
                    session_uuid,
                    workspace_id,
                    spec,
                    worktree_path,
                    attention,
                    telemetry,
                )
                .await;
        }

        let push = evaluate_exit_push(
            worktree_path,
            base_sha,
            pushed_sha.as_deref(),
            spec.bot_kind,
            &telemetry,
        )
        .await?;
        self.finalize_push_outcome(
            run_id,
            session_uuid,
            workspace_id,
            base_sha,
            spec,
            push,
            telemetry,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn finalize_attention(
        &self,
        run_id: Uuid,
        session_uuid: Uuid,
        workspace_id: Uuid,
        spec: &RunSpec,
        worktree_path: &Path,
        attention: super::report::AttentionRequest,
        telemetry: super::report::RunTelemetry,
    ) -> anyhow::Result<RunOutcome> {
        let head_sha = git_rev_parse_head(worktree_path).await.ok();
        sqlx::query(
            "UPDATE maintenance_runs
                SET status = 'blocked',
                    head_sha = $2,
                    blocked_reason = $3,
                    summary = $4,
                    details_json = $5,
                    finished_at = NOW()
              WHERE id = $1",
        )
        .bind(run_id)
        .bind(&head_sha)
        .bind(&attention.summary)
        .bind(telemetry.summary.as_deref().unwrap_or(&attention.title))
        .bind(&attention.details)
        .execute(&self.pool)
        .await?;

        notifications::create_or_update(
            &self.pool,
            CreateNotification {
                kind: attention.kind,
                severity: attention.severity,
                repo_name: Some(spec.repo_name.clone()),
                workspace_id: Some(workspace_id),
                session_uuid: Some(session_uuid),
                run_url: spec.run_url.clone(),
                brain_memory_id: spec.brain_memory_id,
                title: attention.title,
                summary: attention.summary.clone(),
                details_json: json!({
                    "run_id": run_id,
                    "bot_kind": spec.bot_kind.as_str(),
                    "details": attention.details,
                }),
                dedupe_key: Some(spec.dedupe_key.clone()),
            },
        )
        .await?;

        Ok(RunOutcome {
            run_id,
            status: "blocked".to_owned(),
            pushed_sha: None,
            workspace_id: Some(workspace_id),
            session_uuid,
            blocked_reason: Some(attention.summary),
            summary: telemetry.summary,
            rollout_decision: telemetry.rollout_decision,
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn finalize_push_outcome(
        &self,
        run_id: Uuid,
        session_uuid: Uuid,
        workspace_id: Uuid,
        base_sha: &str,
        spec: &RunSpec,
        outcome: PushOutcome,
        telemetry: super::report::RunTelemetry,
    ) -> anyhow::Result<RunOutcome> {
        match outcome {
            PushOutcome::NoChanges => {
                sqlx::query(
                    "UPDATE maintenance_runs
                        SET status = 'no_changes',
                            head_sha = $2,
                            summary = $3,
                            finished_at = NOW()
                      WHERE id = $1",
                )
                .bind(run_id)
                .bind(base_sha)
                .bind(telemetry.summary.as_deref())
                .execute(&self.pool)
                .await?;
                self.cleanup_worktree(workspace_id).await;
                Ok(RunOutcome {
                    run_id,
                    status: "no_changes".to_owned(),
                    pushed_sha: None,
                    workspace_id: None,
                    session_uuid,
                    blocked_reason: None,
                    summary: telemetry.summary,
                    rollout_decision: telemetry.rollout_decision,
                })
            }
            PushOutcome::Pushed {
                pushed_sha,
                inspection,
            } => {
                sqlx::query(
                    "UPDATE maintenance_runs
                        SET status = 'pushed',
                            head_sha = $2,
                            pushed_sha = $2,
                            actions_outcome = 'pending',
                            summary = $3,
                            details_json = $4,
                            finished_at = NOW()
                      WHERE id = $1",
                )
                .bind(run_id)
                .bind(&pushed_sha)
                .bind(telemetry.summary.as_deref())
                .bind(json!({
                    "files_changed": inspection.files_changed,
                    "non_lockfile_lines_changed": inspection.non_lockfile_lines_changed,
                    "changed_paths": inspection.changed_paths,
                    "validations": telemetry.validations,
                    "push_count": telemetry.pushes.len().max(1),
                }))
                .execute(&self.pool)
                .await?;
                let _ = notifications::resolve_by_dedupe_key(&self.pool, &spec.dedupe_key).await;
                let _ = super::ci_heal::reconcile_pending_push_outcomes(&self.pool).await;
                self.cleanup_worktree(workspace_id).await;
                Ok(RunOutcome {
                    run_id,
                    status: "pushed".to_owned(),
                    pushed_sha: Some(pushed_sha),
                    workspace_id: None,
                    session_uuid,
                    blocked_reason: None,
                    summary: telemetry.summary,
                    rollout_decision: telemetry.rollout_decision,
                })
            }
            PushOutcome::Blocked {
                reason,
                head_sha,
                inspection,
            } => {
                sqlx::query(
                    "UPDATE maintenance_runs
                        SET status = 'blocked',
                            head_sha = $2,
                            blocked_reason = $3,
                            summary = $4,
                            details_json = $5,
                            finished_at = NOW()
                      WHERE id = $1",
                )
                .bind(run_id)
                .bind(&head_sha)
                .bind(&reason)
                .bind(telemetry.summary.as_deref())
                .bind(json!({
                    "inspection": inspection,
                    "validations": telemetry.validations,
                }))
                .execute(&self.pool)
                .await?;
                super::retry::notify_push_gate_blocked(
                    &self.pool,
                    run_id,
                    session_uuid,
                    workspace_id,
                    spec,
                    &reason,
                    &head_sha,
                    &inspection,
                )
                .await?;
                Ok(RunOutcome {
                    run_id,
                    status: "blocked".to_owned(),
                    pushed_sha: None,
                    workspace_id: Some(workspace_id),
                    session_uuid,
                    blocked_reason: Some(reason),
                    summary: telemetry.summary,
                    rollout_decision: telemetry.rollout_decision,
                })
            }
        }
    }

    /// Removes preserved `sulion/maint*` worktrees whose notification has been
    /// closed (or whose run finished/crashed) and that have no live PTY attached.
    pub async fn reap_stale_maintenance_worktrees(&self) -> anyhow::Result<usize> {
        let ids = super::retry::list_reapable_maintenance_workspaces(&self.pool).await?;
        let count = ids.len();
        for workspace_id in ids {
            self.cleanup_worktree(workspace_id).await;
        }
        Ok(count)
    }

    async fn cleanup_worktree(&self, workspace_id: Uuid) {
        if let Err(err) = self
            .workspace_state
            .delete_workspace(
                workspace_id,
                DeleteWorkspaceOptions {
                    force: true,
                    delete_branch: true,
                },
            )
            .await
        {
            tracing::warn!(%workspace_id, %err, "cleanup maintenance worktree failed");
        }
    }
}
async fn evaluate_exit_push(
    worktree_path: &Path,
    base_sha: &str,
    pushed_sha: Option<&str>,
    bot_kind: BotKind,
    telemetry: &super::report::RunTelemetry,
) -> anyhow::Result<PushOutcome> {
    let expected_remote = pushed_sha.unwrap_or(base_sha);
    let push = if telemetry.pushes.len() >= super::report::MAX_PUSHES_PER_RUN {
        match gate::evaluate_worktree_from(
            worktree_path,
            base_sha,
            expected_remote,
            bot_kind,
            &telemetry.validations,
        )
        .await?
        {
            gate::GateDecision::NoChanges => PushOutcome::NoChanges,
            gate::GateDecision::Blocked {
                reason,
                head_sha,
                inspection,
            } => PushOutcome::Blocked {
                reason,
                head_sha,
                inspection,
            },
            gate::GateDecision::ReadyToPush {
                head_sha,
                inspection,
            } => PushOutcome::Blocked {
                reason: format!(
                    "push limit reached ({}/{}) with unpushed commit {}",
                    telemetry.pushes.len(),
                    super::report::MAX_PUSHES_PER_RUN,
                    &head_sha[..head_sha.len().min(10)]
                ),
                head_sha,
                inspection: Some(inspection),
            },
        }
    } else {
        gate::evaluate_and_push_from(
            worktree_path,
            base_sha,
            expected_remote,
            bot_kind,
            &telemetry.validations,
        )
        .await?
    };
    Ok(match push {
        PushOutcome::NoChanges => match telemetry.pushes.last().cloned() {
            Some(last) => PushOutcome::Pushed {
                pushed_sha: last.pushed_sha,
                inspection: last.inspection,
            },
            None => PushOutcome::NoChanges,
        },
        other => other,
    })
}

async fn fetch_origin_main(repo_path: &Path) -> anyhow::Result<()> {
    let output = Command::new("git")
        .current_dir(repo_path)
        .args(["fetch", "origin", "main"])
        .output()
        .await
        .with_context(|| format!("git fetch origin main in {}", repo_path.display()))?;
    if !output.status.success() {
        bail!(
            "git fetch origin main failed in {}: {}",
            repo_path.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

async fn git_rev_parse_head(worktree: &Path) -> anyhow::Result<String> {
    let output = Command::new("git")
        .current_dir(worktree)
        .args(["rev-parse", "HEAD"])
        .output()
        .await?;
    ensure!(output.status.success(), "git rev-parse HEAD failed");
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}
