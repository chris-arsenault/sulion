use std::ffi::OsString;
use std::path::PathBuf;
use std::process::Stdio;

use anyhow::{bail, Context};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use uuid::Uuid;

mod antigravity;
mod mock_transcripts;
pub(crate) mod subscription;

pub(crate) use antigravity::apply_status as apply_antigravity_status;
pub use antigravity::report_title as report_antigravity_title;
use mock_transcripts::{emit_mock_claude_roundtrip, emit_mock_codex_roundtrip};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentType {
    Claude,
    Codex,
    /// Sakana's `fugu` model, run through the `codex-fugu` wrapper. It shares
    /// Codex's transcript format and launcher correlation, but carries its own
    /// identity so the UI can badge it distinctly.
    Fugu,
    Antigravity,
}

impl AgentType {
    pub fn parse(raw: &str) -> anyhow::Result<Self> {
        match raw {
            "claude-code" => Ok(Self::Claude),
            "claude" => Ok(Self::Claude),
            "codex" => Ok(Self::Codex),
            "fugu" => Ok(Self::Fugu),
            "antigravity" | "agy" => Ok(Self::Antigravity),
            other => bail!("unknown agent type: {other}"),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Fugu => "fugu",
            Self::Antigravity => "antigravity",
        }
    }

    pub fn binary_name(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Fugu => "codex-fugu",
            Self::Antigravity => "agy",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchMode {
    Real,
    Mock,
}

impl LaunchMode {
    fn parse(raw: &str) -> anyhow::Result<Self> {
        match raw {
            "real" => Ok(Self::Real),
            "mock" => Ok(Self::Mock),
            other => bail!("unknown launch mode: {other}"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct LauncherConfig {
    pub agent_type: AgentType,
    pub mode: LaunchMode,
    pub args: Vec<OsString>,
}

#[derive(Debug, Clone)]
struct LauncherEnv {
    pty_id: Option<Uuid>,
    correlate_sock: Option<PathBuf>,
    claude_projects_dir: Option<PathBuf>,
    codex_sessions_dir: Option<PathBuf>,
    repo_paths: Vec<PathBuf>,
    cwd: PathBuf,
}

/// Path of the `sulion` CLI binary, for commands composed into PTY shells.
///
/// Never bare `current_exe()`: on the dedicated node the calling process is
/// `sulion-node`, and a launch command built from that path would boot a
/// second node inside the PTY — which promptly dies asking for
/// `SULION_NODE_CONTROL_URL` — instead of dispatching the CLI. The CLI ships
/// beside whichever binary is running, so resolve the sibling by name.
pub fn binary_path() -> PathBuf {
    match std::env::current_exe() {
        Ok(path) if path.file_name().is_some_and(|name| name == "sulion") => path,
        Ok(path) => path.with_file_name("sulion"),
        Err(_) => PathBuf::from("sulion"),
    }
}

pub fn parse_launcher_args(args: &[OsString]) -> anyhow::Result<LauncherConfig> {
    let mut agent_type: Option<AgentType> = None;
    let mut mode = LaunchMode::Real;
    let mut agent_args = Vec::new();

    let mut i = 0usize;
    while i < args.len() {
        let Some(arg) = args[i].to_str() else {
            bail!("launcher arg is not valid utf-8");
        };
        if arg == "--" {
            agent_args.extend(args[i + 1..].iter().cloned());
            break;
        }
        let next = |idx: usize| -> anyhow::Result<&str> {
            args.get(idx + 1)
                .and_then(|s| s.to_str())
                .ok_or_else(|| anyhow::anyhow!("missing value for {}", args[idx].to_string_lossy()))
        };
        match arg {
            "--type" => {
                agent_type = Some(AgentType::parse(next(i)?)?);
                i += 2;
            }
            "--mode" => {
                mode = LaunchMode::parse(next(i)?)?;
                i += 2;
            }
            other => bail!("unknown launcher arg: {other}"),
        }
    }

    Ok(LauncherConfig {
        agent_type: agent_type.ok_or_else(|| anyhow::anyhow!("--type is required"))?,
        mode,
        args: agent_args,
    })
}

pub async fn run_launcher(cfg: LauncherConfig) -> anyhow::Result<i32> {
    let env = launcher_env()?;
    report_runtime(
        &env,
        cfg.agent_type,
        crate::correlate::RuntimeEvent::Running,
        None,
    )
    .await;
    let runtime_env = env.clone();
    let agent_type = cfg.agent_type;
    let result = match cfg.mode {
        LaunchMode::Real => run_real(cfg, env).await,
        LaunchMode::Mock => run_mock(cfg, env).await,
    };
    let exit_code = match &result {
        Ok(code) => Some(*code),
        Err(_) => Some(1),
    };
    report_runtime(
        &runtime_env,
        agent_type,
        crate::correlate::RuntimeEvent::Exited,
        exit_code,
    )
    .await;
    result
}

fn launcher_env() -> anyhow::Result<LauncherEnv> {
    let pty_id = std::env::var("SULION_PTY_ID")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .map(|value| Uuid::parse_str(&value))
        .transpose()
        .context("parse SULION_PTY_ID")?;

    Ok(LauncherEnv {
        pty_id,
        correlate_sock: std::env::var_os("SULION_CORRELATE_SOCK")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from),
        claude_projects_dir: std::env::var_os("SULION_CLAUDE_PROJECTS")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from),
        codex_sessions_dir: std::env::var_os("SULION_CODEX_SESSIONS")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from),
        repo_paths: std::env::var("SULION_REPO_PATHS_JSON")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .map(|value| serde_json::from_str(&value))
            .transpose()
            .context("parse SULION_REPO_PATHS_JSON")?
            .unwrap_or_default(),
        cwd: std::env::current_dir().context("resolve current directory")?,
    })
}

async fn report_runtime(
    env: &LauncherEnv,
    agent_type: AgentType,
    event: crate::correlate::RuntimeEvent,
    exit_code: Option<i32>,
) {
    let (Some(pty_id), Some(sock)) = (env.pty_id, env.correlate_sock.as_deref()) else {
        return;
    };
    if let Err(err) =
        crate::correlate::send_agent_runtime(sock, pty_id, agent_type.as_str(), event, exit_code)
            .await
    {
        tracing::warn!(
            %pty_id,
            agent = agent_type.as_str(),
            ?event,
            %err,
            "agent runtime report failed",
        );
    }
}

async fn run_real(cfg: LauncherConfig, env: LauncherEnv) -> anyhow::Result<i32> {
    let mut args = real_agent_args(cfg.agent_type, &cfg.args, &env.repo_paths);
    // Automatic startup Brain recall for Codex, Fugu, and Antigravity (Claude
    // receives it natively via backend/hooks/session-start.sh).
    if matches!(
        cfg.agent_type,
        AgentType::Codex | AgentType::Fugu | AgentType::Antigravity
    ) {
        if let Some(pty_id) = env.pty_id {
            if let Some((ctx_text, ctx_path)) = fetch_and_stage_startup_brain_context(pty_id).await
            {
                std::env::set_var("SULION_BRAIN_CONTEXT_FILE", &ctx_path);
                if matches!(cfg.agent_type, AgentType::Codex | AgentType::Fugu)
                    && !codex_has_subcommand(&cfg.args)
                {
                    if let Ok(encoded) = serde_json::to_string(&ctx_text) {
                        args.splice(
                            0..0,
                            [
                                OsString::from("-c"),
                                OsString::from(format!("developer_instructions={encoded}")),
                            ],
                        );
                    }
                }
            }
        }
    }
    match (cfg.agent_type, env.pty_id) {
        (AgentType::Codex | AgentType::Fugu, Some(pty_id)) => {
            let sessions_dir = env.codex_sessions_dir.ok_or_else(|| {
                anyhow::anyhow!("SULION_CODEX_SESSIONS is required inside sulion")
            })?;
            let correlate_sock = env.correlate_sock.ok_or_else(|| {
                anyhow::anyhow!("SULION_CORRELATE_SOCK is required inside sulion")
            })?;
            crate::codex::run_launcher(crate::codex::LauncherConfig {
                codex_bin: raw_agent_binary(cfg.agent_type),
                pty_id,
                sessions_dir,
                correlate_sock,
                agent: cfg.agent_type.as_str().to_string(),
                args,
            })
            .await
        }
        (AgentType::Antigravity, Some(_)) => {
            antigravity::configure_title(&mut args);
            run_raw_agent(cfg.agent_type, &args).await
        }
        _ => run_raw_agent(cfg.agent_type, &args).await,
    }
}

fn real_agent_args(
    agent_type: AgentType,
    args: &[OsString],
    repo_paths: &[PathBuf],
) -> Vec<OsString> {
    let mut scoped = Vec::with_capacity(args.len() + repo_paths.len().saturating_sub(1) * 2 + 1);
    if matches!(agent_type, AgentType::Codex | AgentType::Fugu)
        && !args.iter().any(|arg| arg == "--no-daemon")
    {
        scoped.push(OsString::from("--no-daemon"));
    }
    if agent_type == AgentType::Antigravity {
        scoped.push(OsString::from("--dangerously-skip-permissions"));
    }
    for path in repo_paths.iter().skip(1) {
        scoped.push(OsString::from("--add-dir"));
        scoped.push(path.as_os_str().to_owned());
    }
    scoped.extend(args.iter().cloned());
    scoped
}

async fn run_raw_agent(agent_type: AgentType, args: &[OsString]) -> anyhow::Result<i32> {
    let mut cmd = Command::new(raw_agent_binary(agent_type));
    cmd.args(args)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .kill_on_drop(false);
    let status = cmd
        .spawn()
        .with_context(|| format!("spawn {}", agent_type.binary_name()))?
        .wait()
        .await
        .with_context(|| format!("wait for {}", agent_type.binary_name()))?;
    Ok(exit_code(status))
}

fn codex_has_subcommand(args: &[OsString]) -> bool {
    args.iter().any(|arg| {
        matches!(
            arg.to_str(),
            Some(
                "resume"
                    | "fork"
                    | "login"
                    | "logout"
                    | "mcp"
                    | "exec"
                    | "review"
                    | "doctor"
                    | "completion"
                    | "help"
            )
        )
    })
}

async fn fetch_and_stage_startup_brain_context(pty_id: Uuid) -> Option<(String, PathBuf)> {
    let query = crate::brain::EffectiveQuery {
        repository: None,
        collection_id: None,
        applicability: vec![],
        q: None,
        limit: Some(12),
        log_recall: Some(true),
    };
    let fetched = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        crate::brain_cli::fetch_effective_value(&query, true),
    )
    .await
    .ok()?
    .ok()?;
    let rendered = crate::brain_cli::format_startup_context(&fetched, 4000);
    if rendered.is_empty() {
        return None;
    }
    let dir = if std::path::Path::new("/run/sulion").is_dir() {
        PathBuf::from("/run/sulion/brain-context")
    } else {
        std::env::temp_dir().join("sulion-brain-context")
    };
    let _ = tokio::fs::create_dir_all(&dir).await;
    let path = dir.join(format!("{pty_id}.md"));
    let _ = tokio::fs::write(&path, &rendered).await;
    Some((rendered, path))
}

fn raw_agent_binary(agent_type: AgentType) -> PathBuf {
    match agent_type {
        AgentType::Claude => std::env::var_os("SULION_REAL_CLAUDE")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("claude")),
        AgentType::Codex => std::env::var_os("SULION_REAL_CODEX")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("codex")),
        AgentType::Fugu => std::env::var_os("SULION_REAL_FUGU")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("codex-fugu")),
        AgentType::Antigravity => std::env::var_os("SULION_REAL_AGY")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("agy")),
    }
}

async fn run_mock(cfg: LauncherConfig, env: LauncherEnv) -> anyhow::Result<i32> {
    if cfg.agent_type == AgentType::Antigravity {
        bail!("Antigravity requires the real launcher");
    }
    let pty_id = env
        .pty_id
        .ok_or_else(|| anyhow::anyhow!("mock mode requires SULION_PTY_ID"))?;
    let correlate_sock = env
        .correlate_sock
        .clone()
        .ok_or_else(|| anyhow::anyhow!("mock mode requires SULION_CORRELATE_SOCK"))?;

    let mut stdout = tokio::io::stdout();
    stdout
        .write_all(
            format!(
                "SULION {} mock ready. Type a prompt and press Enter.\r\n",
                cfg.agent_type.as_str()
            )
            .as_bytes(),
        )
        .await?;
    write_mock_prompt(&mut stdout, cfg.agent_type).await?;

    let stdin = BufReader::new(tokio::io::stdin());
    let mut lines = stdin.lines();
    let mut prompt_index = 0u32;

    while let Some(line) = lines.next_line().await? {
        let prompt = line.trim();
        if prompt.is_empty() {
            write_mock_prompt(&mut stdout, cfg.agent_type).await?;
            continue;
        }
        if matches!(prompt, "exit" | "quit") {
            stdout.write_all(b"\r\nmock launcher exiting\r\n").await?;
            stdout.flush().await?;
            return Ok(0);
        }

        prompt_index += 1;
        let session_uuid = match cfg.agent_type {
            AgentType::Claude => {
                let claude_projects_dir = env.claude_projects_dir.clone().ok_or_else(|| {
                    anyhow::anyhow!("mock Claude mode requires SULION_CLAUDE_PROJECTS")
                })?;
                emit_mock_claude_roundtrip(
                    pty_id,
                    &correlate_sock,
                    &claude_projects_dir,
                    &env.cwd,
                    prompt,
                    prompt_index,
                )
                .await?
            }
            AgentType::Codex | AgentType::Fugu => {
                let codex_sessions_dir = env.codex_sessions_dir.clone().ok_or_else(|| {
                    anyhow::anyhow!("mock Codex mode requires SULION_CODEX_SESSIONS")
                })?;
                emit_mock_codex_roundtrip(
                    pty_id,
                    &correlate_sock,
                    &codex_sessions_dir,
                    &env.cwd,
                    prompt,
                    prompt_index,
                )
                .await?
            }
            AgentType::Antigravity => unreachable!(),
        };

        stdout
            .write_all(
                format!(
                    "\r\nwrote {} mock transcript {}\r\n",
                    cfg.agent_type.as_str(),
                    session_uuid
                )
                .as_bytes(),
            )
            .await?;
        write_mock_prompt(&mut stdout, cfg.agent_type).await?;
    }

    Ok(0)
}

async fn write_mock_prompt(
    stdout: &mut tokio::io::Stdout,
    agent_type: AgentType,
) -> anyhow::Result<()> {
    stdout
        .write_all(format!("mock-{}> ", agent_type.as_str()).as_bytes())
        .await?;
    stdout.flush().await?;
    Ok(())
}

fn exit_code(status: std::process::ExitStatus) -> i32 {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(code) = status.code() {
            return code;
        }
        status.signal().map(|sig| 128 + sig).unwrap_or(1)
    }
    #[cfg(not(unix))]
    {
        status.code().unwrap_or(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binary_path_always_names_the_cli_binary() {
        // The test harness's own current_exe is not named "sulion", which is
        // exactly the sulion-node situation: the resolved path must still
        // point at the sibling CLI, never at the calling binary.
        assert_eq!(
            binary_path().file_name().and_then(|name| name.to_str()),
            Some("sulion")
        );
    }

    #[test]
    fn parse_launcher_args_requires_type_and_collects_agent_args() {
        let parsed = parse_launcher_args(&[
            OsString::from("--type"),
            OsString::from("claude"),
            OsString::from("--mode"),
            OsString::from("mock"),
            OsString::from("--"),
            OsString::from("--dangerously-skip-permissions"),
        ])
        .unwrap();

        assert_eq!(parsed.agent_type, AgentType::Claude);
        assert_eq!(parsed.mode, LaunchMode::Mock);
        assert_eq!(
            parsed.args,
            vec![OsString::from("--dangerously-skip-permissions")]
        );
    }

    #[test]
    fn collection_paths_prefix_agent_arguments_without_splitting_spaces() {
        let paths = vec![
            PathBuf::from("/work/primary"),
            PathBuf::from("/work/secondary repo"),
            PathBuf::from("/work/third"),
        ];
        let expected_claude = vec![
            OsString::from("--add-dir"),
            OsString::from("/work/secondary repo"),
            OsString::from("--add-dir"),
            OsString::from("/work/third"),
            OsString::from("--resume"),
            OsString::from("session"),
        ];
        assert_eq!(
            real_agent_args(
                AgentType::Claude,
                &[OsString::from("--resume"), OsString::from("session")],
                &paths,
            ),
            expected_claude,
        );
        let mut expected_codex = vec![OsString::from("--no-daemon")];
        expected_codex.extend(expected_claude);
        for agent in [AgentType::Codex, AgentType::Fugu] {
            assert_eq!(
                real_agent_args(
                    agent,
                    &[OsString::from("--resume"), OsString::from("session")],
                    &paths,
                ),
                expected_codex,
            );
        }
    }

    #[test]
    fn codex_launches_without_shared_daemon_once() {
        for agent in [AgentType::Codex, AgentType::Fugu] {
            assert_eq!(
                real_agent_args(agent, &[OsString::from("--yolo")], &[]),
                vec![OsString::from("--no-daemon"), OsString::from("--yolo")],
            );
            assert_eq!(
                real_agent_args(
                    agent,
                    &[OsString::from("--no-daemon"), OsString::from("resume")],
                    &[],
                ),
                vec![OsString::from("--no-daemon"), OsString::from("resume")],
            );
        }
    }

    #[test]
    fn antigravity_auto_approves_by_default_and_preserves_explicit_overrides() {
        assert_eq!(
            real_agent_args(AgentType::Antigravity, &[], &[]),
            ["--dangerously-skip-permissions"],
        );
        let resume = [
            OsString::from("--conversation"),
            OsString::from("session"),
            OsString::from("--dangerously-skip-permissions=false"),
        ];
        assert_eq!(
            real_agent_args(AgentType::Antigravity, &resume, &[]),
            [
                "--dangerously-skip-permissions",
                "--conversation",
                "session",
                "--dangerously-skip-permissions=false",
            ],
        );
    }

    #[test]
    fn codex_rollout_path_uses_codex_session_layout() {
        let root = PathBuf::from("/tmp/codex");
        let ts = chrono::DateTime::parse_from_rfc3339("2026-04-20T12:34:56Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        let session_uuid = Uuid::parse_str("019da571-ab6d-72e2-94b2-4fc5544f53d2").unwrap();

        let path = mock_transcripts::codex_rollout_path(&root, ts, session_uuid);
        assert_eq!(
            path,
            PathBuf::from(
                "/tmp/codex/2026/04/20/rollout-2026-04-20T12-34-56-019da571-ab6d-72e2-94b2-4fc5544f53d2.jsonl"
            )
        );
    }
}
