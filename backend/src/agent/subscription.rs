use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{ensure, Context};
use serde::Deserialize;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use uuid::Uuid;

pub(crate) const BOT_MODEL_ARGS: [&str; 2] = ["--model", "sonnet"];

/// Register the transcript before launch. The job and its tools keep the
/// caller's scope, so reflection can still read and update personal memories.
pub(crate) async fn register_bot_session(
    pool: &crate::db::Pool,
    job_id: i64,
    kind: &str,
) -> anyhow::Result<Uuid> {
    Ok(sqlx::query_scalar(
        "WITH bot AS (
             INSERT INTO public.claude_sessions (session_uuid, agent, tenant_id)
             VALUES (gen_random_uuid(), 'claude-code', 'sulion')
             RETURNING session_uuid
         )
         INSERT INTO public.brain_cognition_sessions (session_uuid, job_id, kind)
         SELECT session_uuid, $1, $2 FROM bot
         RETURNING session_uuid",
    )
    .bind(job_id)
    .bind(kind)
    .fetch_one(pool)
    .await?)
}

/// Brain jobs keep their named transcript and use a private tool server.
/// Text-only jobs consume untrusted text on stdin without persisting a copy.
pub(crate) enum PrintInput<'a> {
    Mcp {
        brief: &'a str,
        config: &'a Path,
        allowed: &'a str,
        session: Uuid,
        name: &'a str,
    },
    Text(&'a [u8]),
}

#[derive(Clone)]
pub(crate) struct ClaudeCode {
    agent_home: PathBuf,
}

impl ClaudeCode {
    pub(crate) fn new(agent_home: PathBuf) -> anyhow::Result<Self> {
        ensure!(
            agent_home.is_absolute(),
            "the Claude Code home must be absolute"
        );
        Ok(Self { agent_home })
    }

    pub(crate) async fn verify_subscription(&self) -> anyhow::Result<()> {
        let scratch = tempfile::tempdir()?;
        let child = self
            .command(scratch.path())
            .args(["auth", "status", "--json"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("launch Claude Code auth status for background work")?;
        let output = tokio::time::timeout(Duration::from_secs(15), child.wait_with_output())
            .await
            .context("Claude Code auth status timed out")??;
        let login: Login = serde_json::from_slice(&output.stdout).with_context(|| {
            format!(
                "Claude Code auth status returned {} without a login record",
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
            "Claude Code auth status requires an existing Claude subscription sign-in"
        );
        Ok(())
    }

    pub(crate) async fn print(
        &self,
        system_prompt: &str,
        input: PrintInput<'_>,
        timeout: Duration,
    ) -> anyhow::Result<Vec<u8>> {
        let scratch = tempfile::tempdir()?;
        let mut command = self.command(scratch.path());
        command.args(BOT_MODEL_ARGS).arg("-p");
        let text = match input {
            PrintInput::Mcp {
                brief,
                config,
                allowed,
                session,
                name,
            } => {
                command
                    .arg(brief)
                    .args([
                        "--allowedTools",
                        allowed,
                        "--session-id",
                        &session.to_string(),
                        "--name",
                        name,
                    ])
                    .arg("--mcp-config")
                    .arg(config)
                    .stdout(Stdio::null())
                    .stderr(Stdio::piped());
                None
            }
            PrintInput::Text(bytes) => {
                command
                    .arg("--no-session-persistence")
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null());
                Some(bytes)
            }
        };
        let mut child = command
            .args([
                "--restricted",
                "--settings",
                r#"{"disableAllHooks":true}"#,
                "--strict-mcp-config",
                "--tools",
                "",
                "--permission-prompts",
                "none",
                "--disable-slash-commands",
                "--system-prompt",
                system_prompt,
            ])
            .spawn()
            .context("launch signed-in Claude Code background job")?;
        let output = tokio::time::timeout(timeout, async move {
            if let Some(bytes) = text {
                let mut stdin = child.stdin.take().context("missing bot input pipe")?;
                stdin.write_all(bytes).await?;
            }
            child
                .wait_with_output()
                .await
                .context("wait for background bot")
        })
        .await
        .context("Claude Code background job timed out")??;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let tail = stderr
                .trim()
                .chars()
                .rev()
                .take(400)
                .collect::<String>()
                .chars()
                .rev()
                .collect::<String>();
            anyhow::bail!(
                "Claude Code background job failed ({}): {tail}",
                output.status
            );
        }
        Ok(output.stdout)
    }

    fn command(&self, scratch: &Path) -> Command {
        let mut command = Command::new(self.agent_home.join(".local/bin/claude"));
        command
            .args(["--setting-sources", ""])
            .current_dir(scratch)
            .env_clear()
            .env("HOME", &self.agent_home)
            .env("PATH", "/usr/bin:/bin")
            .env("DISABLE_AUTOUPDATER", "1")
            .stdin(Stdio::null())
            .kill_on_drop(true);
        command
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Login {
    logged_in: bool,
    auth_method: Option<String>,
    api_provider: Option<String>,
    subscription_type: Option<String>,
}
