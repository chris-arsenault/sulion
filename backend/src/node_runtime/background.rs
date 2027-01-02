//! Noninteractive sessions use the same PTY, runtime events and launcher as
//! interactive sessions. The finite shell exits with the agent's exit status.
use super::*;
use crate::background::Job;
use anyhow::{ensure, Context};
use std::time::Duration;

impl NodeRuntime {
    pub(super) async fn run_background(
        &self,
        req: &SessionCreateRequest,
        job: &Job,
    ) -> Result<Value, RuntimeError> {
        let result = self.finite_session(req, job).await?;
        Ok(Value::String(result))
    }

    async fn finite_session(
        &self,
        req: &SessionCreateRequest,
        job: &Job,
    ) -> anyhow::Result<String> {
        let id = req.session_id;
        let owner: String = sqlx::query_scalar("SELECT tenant_id FROM session_owners WHERE id=$1")
            .bind(id)
            .fetch_one(&self.pool)
            .await?;
        ensure!(
            owner == "sulion",
            "background session requires a controller owner"
        );
        let base = if Path::new("/run/sulion").is_dir() {
            PathBuf::from("/run/sulion")
        } else {
            std::env::temp_dir()
        };
        let scratch = tempfile::Builder::new().prefix("job-").tempdir_in(base)?;
        let root = scratch.path();
        let mut cleanup = None;
        let mut workspace = None;
        let mut cwd = root.to_owned();
        if job.role == "maintenance" {
            let ws = self
                .load_workspace(
                    req.existing_workspace_id
                        .context("missing maintenance workspace")?,
                )
                .await?;
            ensure!(
                ws.repo_name == req.repo && ws.state == "active" && ws.kind != "main",
                "invalid maintenance worktree"
            );
            cwd = ws.path.clone();
            workspace = Some(pty_workspace_metadata(&ws));
        } else if job.role == "investigation" && !req.repo.is_empty() {
            let repo = self.repo_root(&req.repo)?;
            cwd = root.join("repo");
            ensure!(
                tokio::process::Command::new("git")
                    .current_dir(&repo)
                    .args(["worktree", "add", "--detach"])
                    .arg(&cwd)
                    .arg("HEAD")
                    .status()
                    .await?
                    .success(),
                "cannot create investigation worktree"
            );
            cleanup = Some(repo);
        }
        let outcome = async {
            let (cmd, seconds) = command(job, id, root)?;
            // A test binary can only invoke a fixture in its disposable repo root.
            #[cfg(feature="integration-tests")]
            let cmd={
                let dir=shell_quote(&self.repos_root);
                let cmd=cmd.replace(&shell_quote(&crate::agent::binary_path()),&format!("{dir}/sulion"));
                format!("export SULION_REAL_CLAUDE={dir}/fixture SULION_CORRELATE_SOCK={dir}/fixture.sock\n{cmd} 2>{dir}/fixture.err")
            };
            let params = SpawnParams {
                id: Some(id),
                node_id: Some(self.node_id),
                node_boot_id: Some(self.boot_id),
                repo: req.repo.clone(),
                working_dir: cwd.clone(),
                workspace,
                meta_repo: None,
                additional_repo_roots: vec![],
                shell: "/bin/bash".into(),
                args: vec!["-c".into(), cmd],
                cols: req.cols,
                rows: req.rows,
                initial_agent_runtime_agent: Some("claude".into()),
                headless: true,
                spawned_by_pty_id: req.spawned_by_pty_id,
                dispatch_prompt: None,
            };
            {
                let _guard = self.repo_lifecycle_gate.read().await;
                self.pty
                    .spawn_with_options(params, job.role == "maintenance", None)
                    .await?;
            }
            // The maintenance runner already waits under its advisory lock and
            // applies its timeout and push gate to this exact PTY.
            if job.role == "maintenance" {
                return Ok(String::new());
            }
            let wait = async {
                loop {
                    let (state, exit): (String, Option<i32>) =
                        sqlx::query_as("SELECT state,exit_code FROM pty_sessions WHERE id=$1")
                            .bind(id)
                            .fetch_one(&self.pool)
                            .await?;
                    if state != "live" {
                        ensure!(
                            state == "dead" && exit == Some(0),
                            "{} session ended ({state}, exit {exit:?})",
                            job.role
                        );
                        return Ok::<_, anyhow::Error>(());
                    }
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            };
            if let Err(err) = tokio::time::timeout(Duration::from_secs(seconds), wait)
                .await
                .map_err(anyhow::Error::from)
                .and_then(|v| v)
            {
                if err.is::<tokio::time::error::Elapsed>() {
                    self.pty.delete(id).await?;
                }
                return Err(err);
            }
            Ok(if job.role == "topics" {
                tokio::fs::read_to_string(root.join("output")).await?
            } else {
                String::new()
            })
        }
        .await;
        if let Some(repo) = cleanup {
            let _ = tokio::process::Command::new("git")
                .current_dir(repo)
                .args(["worktree", "remove", "--force"])
                .arg(cwd)
                .status()
                .await;
        }
        outcome
    }
}

fn command(job: &Job, id: Uuid, root: &Path) -> anyhow::Result<(String, u64)> {
    let mut args = vec![
        "--print",
        "--model",
        "sonnet",
        "--strict-mcp-config",
        "--disable-slash-commands",
        "--system-prompt",
        &job.system,
    ];
    let session = id.to_string();
    let name = format!("Sulion {} {id}", job.role);
    let mut redirect = "</dev/null".to_owned();
    if job.role == "topics" {
        std::fs::write(root.join("input"), job.prompt.as_bytes())?;
        args.extend([
            "--restricted",
            "--no-session-persistence",
            "--tools",
            "",
            "--setting-sources",
            "",
            "--settings",
            r#"{"disableAllHooks":true}"#,
        ]);
        redirect = format!(
            "<{} >{}",
            shell_quote(&root.join("input")),
            shell_quote(&root.join("output"))
        );
    } else {
        args.extend(["--session-id", &session, "--name", &name]);
    }
    let seconds = match job.role.as_str() {
        "topics" => 180,
        "maintenance" => {
            args.extend(["--permission-mode", "bypassPermissions"]);
            1500
        }
        "investigation" => {
            args.extend([
                "--permission-mode",
                "bypassPermissions",
                "--disallowedTools",
                "Edit,Write,NotebookEdit",
            ]);
            1200
        }
        "reflection" | "synthesis" | "consolidation" => {
            args.extend([
                "--tools",
                "Bash",
                "--permission-mode",
                "dontAsk",
                "--allowedTools",
                "Bash(sulion brain:*)",
            ]);
            if job.role == "reflection" {
                1800
            } else {
                1200
            }
        }
        _ => anyhow::bail!("unknown background job"),
    };
    if job.role != "topics" {
        args.extend(["--", &job.prompt]);
    }
    let command = launcher_command(AgentType::Claude, &args);
    let git = if matches!(job.role.as_str(), "maintenance" | "investigation") {
        "export GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=remote.origin.pushurl GIT_CONFIG_VALUE_0=disabled://sulion-push-gate\n"
    } else {
        ""
    };
    Ok((format!("{git}exec {command} {redirect}"), seconds))
}
