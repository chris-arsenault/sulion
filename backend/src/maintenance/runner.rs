//! Isolated `sulion-devenv` execution harness for maintenance bots.
//!
//! Lifecycle of one maintenance run:
//! 1. Acquire Postgres advisory lock (`sulion/maintenance/worker`) so at most
//!    one bot runs on the dev node at a time.
//! 2. Verify active-human lock, circuit breaker, daily push cap, and Claude
//!    subscription auth.
//! 3. `git fetch origin main` in the canonical repo, then create an isolated
//!    worktree branched at `origin/main` via `WorkspaceManager`.
//! 4. Register `claude_sessions` + `brain_cognition_sessions (kind='maintenance')`
//!    + `maintenance_runs` + repo-scoped `secret_pty` broker credential.
//! 5. Start loopback `MaintenanceMcp` and launch signed-in `claude --print`
//!    inside the active `sulion-devenv` container (`docker exec` in direct mode,
//!    direct subprocess in non-direct mode) with `remote.origin.pushurl`
//!    disabled so the agent cannot push directly.
//! 6. Evaluate `gate::evaluate_and_push` in Rust:
//!    - `Pushed`: record pushed SHA, set `actions_outcome = 'pending'`, delete
//!      temporary worktree.
//!    - `NoChanges`: record `no_changes`, delete temporary worktree.
//!    - `Blocked` or `request_attention`: preserve the isolated worktree and
//!      create/update a Sulion notification linked to the worktree & session.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use anyhow::{bail, ensure, Context};
use serde::Deserialize;
use serde_json::json;
use sqlx::postgres::PgAdvisoryLock;
use sqlx::Either;
use tokio::net::TcpListener;
use tokio::process::Command;
use uuid::Uuid;

use crate::db::Pool;
use crate::devenv::launcher::container_name_for;
use crate::devenv::link::DEFAULT_IDENT;
use crate::ingest::jobs;
use crate::notifications::{self, CreateNotification, NotificationSeverity};
use crate::pty::PtyManager;
use crate::secret_pty;
use crate::worktree::{DeleteWorkspaceOptions, WorkspaceManager};

use super::eligibility::{
    is_breaker_tripped_for, is_repo_busy_with_human, pushes_last_24h, DAILY_PUSH_CAP,
};
use super::gate::{self, PushOutcome};
use super::mcp::{MaintenanceMcp, RolloutDecision};
use super::BotKind;

static MAINTENANCE_LOCK: LazyLock<PgAdvisoryLock> =
    LazyLock::new(|| PgAdvisoryLock::new("sulion/maintenance/worker"));

const BOT_TIMEOUT: Duration = Duration::from_secs(25 * 60);

const BOT_SYSTEM_PROMPT: &str = concat!(
    "You are an autonomous Sulion maintenance bot operating inside an isolated Git worktree ",
    "branched cleanly from origin/main.\n\n",
    "Rules:\n",
    "1. Call mcp__maintenance__recall_knowledge for this repository first so you respect ",
    "project conventions and documented exceptions.\n",
    "2. Make minimal, clean, well-verified edits only for the requested maintenance task.\n",
    "3. NEVER weaken tests or lints (no #[ignore], no .skip, no `|| true`, no deleting tests), ",
    "NEVER modify database migrations, NEVER modify IAM/security/destroy Terraform blocks, and ",
    "NEVER commit secrets or .env files. Sulion's mechanical push gate will block any such diff.\n",
    "4. Do NOT run `git push` — Sulion disables direct pushes and runs its own push gate after ",
    "you exit.\n",
    "5. After committing your final changes cleanly (clean `git status`), run the repository's ",
    "real validation commands (e.g. `Makefile` targets, `cargo test`, `cargo clippy`, `pnpm test`, ",
    "`pnpm typecheck`) and call `mcp__maintenance__report_validation` with the EXACT 40-char ",
    "`git rev-parse HEAD` SHA and `passed: true`.\n",
    "6. Always call `mcp__maintenance__record_summary` before finishing.\n",
    "7. If a task requires a human product/architecture decision, a breaking major upgrade that ",
    "cannot be safely migrated, missing logs, expired secrets/credentials, or infrastructure ",
    "outages, do NOT force a hacky commit: call `mcp__maintenance__request_attention` with a ",
    "clear, concise summary and exit cleanly so Sulion preserves the worktree and notifies the user."
);

#[derive(Debug, Clone)]
pub struct RunSpec {
    pub bot_kind: BotKind,
    pub repo_name: String,
    pub trigger_reason: String,
    pub trigger_key: String,
    pub brief: String,
    pub dedupe_key: String,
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
    agent_home: PathBuf,
}

impl MaintenanceRunner {
    pub fn new(
        pool: Pool,
        repos_root: PathBuf,
        workspace_state: Arc<WorkspaceManager>,
        pty: Arc<PtyManager>,
        node_id: Uuid,
    ) -> anyhow::Result<Self> {
        let agent_home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/home/sulion"));
        ensure!(
            agent_home.is_absolute(),
            "maintenance runner requires an absolute HOME directory"
        );
        Ok(Self {
            pool,
            repos_root,
            workspace_state,
            pty,
            node_id,
            agent_home,
        })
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

        verify_claude_subscription(&self.agent_home).await?;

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
        let session_uuid = register_maintenance_session(&self.pool, job.id()).await?;

        sqlx::query(
            "INSERT INTO maintenance_runs (
                 id, bot_kind, repo_name, trigger_reason, trigger_key,
                 workspace_id, cognition_session_uuid, job_id, status, base_sha
             )
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'running', $9)",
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
        .execute(&self.pool)
        .await?;

        let broker_key = secret_pty::prepare_pty_credential(run_id, &spec.repo_name).await?;
        let outcome = self
            .run_agent_and_gate(
                run_id,
                session_uuid,
                &spec,
                &workspace.path,
                workspace.id,
                &base_sha,
                broker_key.as_deref(),
            )
            .await;
        secret_pty::revoke_pty_credential(run_id).await;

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
                run_url: None,
                brain_memory_id: spec.brain_memory_id,
                title: format!(
                    "Maintenance bot failed on {} ({})",
                    spec.repo_name,
                    spec.bot_kind.as_str()
                ),
                summary: err_msg,
                details_json: json!({ "run_id": run_id }),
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
        broker_key: Option<&Path>,
    ) -> anyhow::Result<RunOutcome> {
        let mcp = MaintenanceMcp::new(self.pool.clone(), spec.repo_name.clone());
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
        let address = listener.local_addr()?;
        let path = format!("/mcp/{}", Uuid::new_v4());
        let (router, config) = mcp
            .clone()
            .into_loopback_router(&path, vec![address.to_string()]);
        let shutdown = config.cancellation_token.clone().drop_guard();
        let mcp_url = format!("http://{address}{path}");

        let mcp_config_dir = shared_runtime_dir(&self.agent_home);
        tokio::fs::create_dir_all(&mcp_config_dir).await.ok();
        let mcp_config_path = mcp_config_dir.join(format!("maint-{run_id}.mcp.json"));
        tokio::fs::write(
            &mcp_config_path,
            serde_json::to_vec(&json!({
                "mcpServers": {
                    "maintenance": { "type": "http", "url": mcp_url }
                }
            }))?,
        )
        .await
        .context("write maintenance MCP config")?;

        let container = self.active_devenv_container().await;
        let agent_result = tokio::select! {
            res = run_claude_in_worktree(
                &self.agent_home,
                worktree_path,
                &mcp_config_path,
                session_uuid,
                run_id,
                &spec.brief,
                broker_key,
                container.as_deref(),
            ) => res,
            serve = async { axum::serve(listener, router).await } => {
                serve.context("serve private maintenance MCP")?;
                bail!("maintenance MCP stopped before agent finished");
            }
        };
        drop(shutdown);
        let _ = tokio::fs::remove_file(&mcp_config_path).await;
        agent_result?;

        let telemetry = mcp.snapshot().await;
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

        let push = gate::evaluate_and_push(
            worktree_path,
            base_sha,
            spec.bot_kind,
            &telemetry.validations,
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
        attention: super::mcp::AttentionRequest,
        telemetry: super::mcp::RunTelemetry,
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
                run_url: None,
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
        telemetry: super::mcp::RunTelemetry,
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
                }))
                .execute(&self.pool)
                .await?;
                let _ = notifications::resolve_by_dedupe_key(&self.pool, &spec.dedupe_key).await;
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
                notifications::create_or_update(
                    &self.pool,
                    CreateNotification {
                        kind: format!("{}_gate_blocked", spec.bot_kind.as_str()),
                        severity: NotificationSeverity::ActionRequired,
                        repo_name: Some(spec.repo_name.clone()),
                        workspace_id: Some(workspace_id),
                        session_uuid: Some(session_uuid),
                        run_url: None,
                        brain_memory_id: spec.brain_memory_id,
                        title: format!(
                            "Push gate blocked {} on {}",
                            spec.bot_kind.as_str(),
                            spec.repo_name
                        ),
                        summary: reason.clone(),
                        details_json: json!({
                            "run_id": run_id,
                            "head_sha": head_sha,
                            "inspection": inspection,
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
                    blocked_reason: Some(reason),
                    summary: telemetry.summary,
                    rollout_decision: telemetry.rollout_decision,
                })
            }
        }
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

    async fn active_devenv_container(&self) -> Option<String> {
        if !std::env::var("SULION_DOCKER_MODE").is_ok_and(|m| m == "direct") {
            return None;
        }
        let status = self.pty.devenv_status().await?;
        if status.current_ident == DEFAULT_IDENT || status.current_ident.is_empty() {
            return None;
        }
        Some(container_name_for(&status.current_ident))
    }
}

fn shared_runtime_dir(agent_home: &Path) -> PathBuf {
    let run_dir = PathBuf::from("/run/sulion/maint");
    if Path::new("/run/sulion").is_dir() {
        run_dir
    } else {
        agent_home.join(".cache/sulion-maint")
    }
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

async fn register_maintenance_session(pool: &Pool, job_id: i64) -> anyhow::Result<Uuid> {
    let session_uuid = Uuid::new_v4();
    let mut tx = pool.begin().await?;
    sqlx::query(
        "INSERT INTO claude_sessions (session_uuid, agent) VALUES ($1, 'claude-code')
         ON CONFLICT (session_uuid) DO NOTHING",
    )
    .bind(session_uuid)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO brain_cognition_sessions (session_uuid, job_id, kind)
         VALUES ($1, $2, 'maintenance')
         ON CONFLICT (session_uuid) DO NOTHING",
    )
    .bind(session_uuid)
    .bind(job_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(session_uuid)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClaudeLogin {
    logged_in: bool,
    auth_method: Option<String>,
    api_provider: Option<String>,
    subscription_type: Option<String>,
}

async fn verify_claude_subscription(agent_home: &Path) -> anyhow::Result<()> {
    let scratch = tempfile::tempdir()?;
    let child = Command::new(agent_home.join(".local/bin/claude"))
        .args(["--setting-sources", "", "auth", "status", "--json"])
        .current_dir(scratch.path())
        .env_clear()
        .env("HOME", agent_home)
        .env("PATH", "/usr/bin:/bin")
        .env("DISABLE_AUTOUPDATER", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .context("launch Claude Code auth status for maintenance bot")?;
    let output = tokio::time::timeout(Duration::from_secs(15), child.wait_with_output())
        .await
        .context("Claude Code auth status timed out")??;
    let login: ClaudeLogin = serde_json::from_slice(&output.stdout).with_context(|| {
        format!(
            "Claude Code auth status returned {} without login JSON",
            output.status
        )
    })?;
    ensure!(
        output.status.success()
            && login.logged_in
            && login.auth_method.as_deref() == Some("claude.ai")
            && login.api_provider.as_deref() == Some("firstParty")
            && login
                .subscription_type
                .as_deref()
                .is_some_and(|plan| !plan.is_empty() && plan != "free"),
        "maintenance bot requires an active Claude subscription sign-in"
    );
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn run_claude_in_worktree(
    agent_home: &Path,
    worktree: &Path,
    mcp_config_path: &Path,
    session_uuid: Uuid,
    run_id: Uuid,
    brief: &str,
    broker_key: Option<&Path>,
    devenv_container: Option<&str>,
) -> anyhow::Result<()> {
    let claude_bin = agent_home.join(".local/bin/claude");
    let session_id = session_uuid.to_string();
    let session_name = format!("Sulion maintenance {}", &run_id.simple().to_string()[..8]);

    let mut env_pairs: Vec<(String, String)> = vec![
        ("HOME".to_owned(), agent_home.to_string_lossy().into_owned()),
        ("DISABLE_AUTOUPDATER".to_owned(), "1".to_owned()),
        ("SULION_PTY_ID".to_owned(), run_id.to_string()),
        // Mechanically disable direct `git push` inside the bot's environment:
        // only Sulion's Rust push gate has push capability.
        ("GIT_CONFIG_COUNT".to_owned(), "1".to_owned()),
        (
            "GIT_CONFIG_KEY_0".to_owned(),
            "remote.origin.pushurl".to_owned(),
        ),
        (
            "GIT_CONFIG_VALUE_0".to_owned(),
            "disabled://sulion-push-gate".to_owned(),
        ),
    ];
    if let Some(key) = broker_key {
        env_pairs.push((
            "SULION_SECRET_BROKER_KEY_PATH".to_owned(),
            key.to_string_lossy().into_owned(),
        ));
    }
    for key in [
        "SULION_SECRET_BROKER_URL",
        "SULION_CONTROL_TLS_CA",
        "SULION_RETRIEVAL_URL",
        "SULION_CODE_INTEL_URL",
        "SULION_DOCKER_MODE",
    ] {
        if let Ok(val) = std::env::var(key) {
            if !val.trim().is_empty() {
                env_pairs.push((key.to_owned(), val));
            }
        }
    }

    let claude_args = vec![
        claude_bin.to_string_lossy().into_owned(),
        "--print".to_owned(),
        brief.to_owned(),
        "--settings".to_owned(),
        r#"{"disableAllHooks":true}"#.to_owned(),
        "--strict-mcp-config".to_owned(),
        "--mcp-config".to_owned(),
        mcp_config_path.to_string_lossy().into_owned(),
        "--permission-mode".to_owned(),
        "bypassPermissions".to_owned(),
        "--disable-slash-commands".to_owned(),
        "--session-id".to_owned(),
        session_id,
        "--name".to_owned(),
        session_name,
        "--system-prompt".to_owned(),
        BOT_SYSTEM_PROMPT.to_owned(),
    ];

    let mut command = if let Some(container) = devenv_container {
        let mut cmd = Command::new("docker");
        cmd.args(["exec", "-i", "-w"])
            .arg(worktree)
            .args(["-u", "sulion"]);
        for (k, v) in &env_pairs {
            cmd.arg("-e").arg(format!("{k}={v}"));
        }
        cmd.arg(container).args(["nice", "-n", "10"]);
        cmd.args(&claude_args);
        cmd
    } else {
        let mut cmd = Command::new(&claude_args[0]);
        cmd.current_dir(worktree);
        for (k, v) in &env_pairs {
            cmd.env(k, v);
        }
        cmd.args(&claude_args[1..]);
        cmd
    };

    let child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .context("launch maintenance bot Claude process")?;

    let output = tokio::time::timeout(BOT_TIMEOUT, child.wait_with_output())
        .await
        .context("maintenance bot run timed out")??;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let tail: String = stderr
            .trim()
            .chars()
            .rev()
            .take(500)
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        bail!(
            "maintenance bot Claude process failed ({}): {tail}",
            output.status
        );
    }
    Ok(())
}
