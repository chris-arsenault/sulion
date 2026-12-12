//! Unified Brain background cognition runners and scheduler:
//! - Daily reflection & 14-day rolling backfill (Phase 2)
//! - Semantic reconciliation & conflict classification (Phase 3)
//! - Active inquiry investigation with read-only repo/execution verification (Phase 5)
//! - Cross-project synthesis, revalidation & stale archival (Phase 6)
//!
//! All four run enabled by default in production (no feature flags), honor
//! `brain_job_schedules` pause/cadence/manual-trigger controls from Postgres,
//! and execute under Postgres advisory locks so foreground work stays responsive.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use anyhow::{bail, Context};
use chrono::Utc;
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
use crate::pty::PtyManager;

use super::inquiries::{self, ListInquiriesQuery, UpdateInquiryInput};
use super::mcp::{BrainMcp, RetrievalEndpoint, SHARED_TOOL_NAMES};
use super::reconcile::{self, CandidateQuery};
use super::reflection::{Reflection, ReflectionOptions};
use super::schedules;

static COGNITION_LOCK: LazyLock<PgAdvisoryLock> =
    LazyLock::new(|| PgAdvisoryLock::new("sulion/brain/cognition"));

const SCHEDULER_TICK: Duration = Duration::from_secs(60);
const COGNITION_TIMEOUT: Duration = Duration::from_secs(20 * 60);

const RECONCILE_PROMPT: &str = concat!(
    "You are Sulion Brain's reconciliation agent. Compare semantically similar active memories ",
    "returned by list_reconciliation_candidates.\n\n",
    "Rules:\n",
    "1. Similarity proposes candidates only — NEVER treat similarity as equivalence or authority.\n",
    "2. Inspect both memories with get_memory (including evidence, scope, applicability, and authority).\n",
    "3. Choose the exact semantic relationship via link_memories: equivalent, reinforces, complements, ",
    "specializes, refines, contradicts, supersedes, or derived_from.\n",
    "4. Preserve local/repository exceptions: never widen a scoped correction or override higher ",
    "authority (user/project) with observation/inference.\n",
    "5. If two memories genuinely conflict and cannot be reconciled by scope/authority, record a ",
    "`contradicts` link AND call open_inquiry so active cognition or the user resolves it.\n",
    "6. Always call mark_reconciliation_reviewed for each pair you finish evaluating."
);

const INVESTIGATE_PROMPT: &str = concat!(
    "You are Sulion Brain's active investigation agent. You are running in a READ-ONLY isolated ",
    "checkout with NO secret access and NO push capability.\n\n",
    "Rules:\n",
    "1. Investigate the assigned Brain inquiry using repository files, `git log`/`git show`, ",
    "mcp__brain__get_repo_ci_status (for polled GitHub Actions CI state and DORA deployment outcomes ",
    "in Postgres without needing GitHub credentials), and safe read-only verification commands ",
    "(e.g., `cargo check`, `cargo test` in scratch, `rg`).\n",
    "2. Do NOT modify tracked files in the user's active workspaces and do NOT attempt pushes or ",
    "network/production writes.\n",
    "3. Record every verified finding with mcp__brain__record_observation (repository_observation for ",
    "code/git findings with commit_sha + file_path; execution_observation for command/test outcomes ",
    "with command + exit_code + output_excerpt).\n",
    "4. Create or revise Brain memories citing those observation IDs (kind='repository_observation' ",
    "or 'execution_observation', role='verification' or 'contradiction'). Lead every memory body ",
    "with the verified conclusion/rule in 1-2 sentences, keeping mutable commit/deploy snapshots ",
    "separate or time-bounded with valid_until.\n",
    "5. Call resolve_inquiry with a concise evidence-grounded resolution and resolved_memory_id when ",
    "resolved (or leave open with added evidence if still inconclusive)."
);

const SYNTHESIS_PROMPT: &str = concat!(
    "You are Sulion Brain's cross-project synthesis and maintenance agent.\n\n",
    "Rules:\n",
    "1. Review recent active memories across repositories via search_knowledge and list_episodes.\n",
    "2. When 2+ repositories share a durable engineering pattern, lesson, or antipattern, synthesize ",
    "a transferable global or collection memory citing the originating repository memories via ",
    "evidence (kind='memory', role='derivation') and link_memories (kind='derived_from'). Lead the ",
    "body with the actionable transferable rule/practice in the first 1-2 sentences, then list the ",
    "originating repository examples below.\n",
    "3. NEVER replace or delete the originating repository-specific lessons, and NEVER mint ",
    "mandatory=true or user/project authority on synthesized patterns.\n",
    "4. When a repository-scoped engineering fact looks stale against newer commits or superseded ",
    "work, call open_inquiry for targeted revalidation or archive clearly obsolete inferred blurbs.\n",
    "5. If a pattern is clearly a portable tooling/build/linter/CI convention ready for peer repos, ",
    "you may call propose_ecosystem_rollout citing the synthesized memory_id."
);

pub fn start(pool: Pool, repos_root: PathBuf, pty: Arc<PtyManager>) {
    if cfg!(feature = "integration-tests") {
        return;
    }
    let agent_home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/home/sulion"));
    let retrieval = RetrievalEndpoint::from_env();
    let reflection = match Reflection::new_with_retrieval(agent_home.clone(), retrieval.clone()) {
        Ok(r) => r,
        Err(error) => {
            tracing::warn!(%error, "Brain cognition scheduler could not start");
            return;
        }
    };

    tokio::spawn(async move {
        let mut tick = tokio::time::interval(SCHEDULER_TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tick.tick().await;
            if let Err(error) = run_scheduler_tick(
                &pool,
                &agent_home,
                &repos_root,
                &pty,
                &reflection,
                retrieval.clone(),
            )
            .await
            {
                tracing::warn!(%error, "Brain cognition scheduler tick failed");
            }
        }
    });
}

async fn run_scheduler_tick(
    pool: &Pool,
    agent_home: &Path,
    repos_root: &Path,
    pty: &Arc<PtyManager>,
    reflection: &Reflection,
    retrieval: Option<RetrievalEndpoint>,
) -> anyhow::Result<()> {
    // Always expire stale valid_until memories deterministically (no LLM needed).
    let _ = archive_expired_memories(pool).await;

    let all_schedules = schedules::list_schedules(pool).await?;
    let now = Utc::now();

    for sched in all_schedules {
        let manual = sched.trigger_requested_at.is_some();
        if sched.paused && !manual {
            continue;
        }
        let due = manual
            || sched
                .last_completed_at
                .is_none_or(|at| (now - at).num_hours() >= i64::from(sched.cadence_hours));
        if !due {
            continue;
        }

        if manual {
            let _ = schedules::clear_manual_trigger(pool, &sched.job_kind).await;
        }

        let ran = match sched.job_kind.as_str() {
            "reflection" => {
                if manual {
                    let _ = reflection.run_now(pool, ReflectionOptions::default()).await;
                } else {
                    let _ = reflection.run_if_due(pool).await;
                }
                true
            }
            "reconciliation" => run_reconciliation(pool, agent_home, retrieval.clone()).await?,
            "investigation" => {
                run_investigation(pool, agent_home, repos_root, pty, retrieval.clone()).await?
            }
            "synthesis" => run_synthesis(pool, agent_home, retrieval.clone()).await?,
            _ => false,
        };
        if ran {
            return Ok(());
        }
    }
    Ok(())
}

/// Deterministically archives active memories whose `valid_until` timestamp is
/// in the past so expired context leaves normal recall cleanly.
pub async fn archive_expired_memories(pool: &Pool) -> anyhow::Result<u64> {
    let result = sqlx::query(
        "UPDATE brain_revisions r
            SET state = 'archived'
           FROM brain_memories m
          WHERE m.id = r.memory_id
            AND m.head_revision = r.revision
            AND r.state = 'active'
            AND r.valid_until IS NOT NULL
            AND r.valid_until < NOW()",
    )
    .execute(pool)
    .await?;
    Ok(result.rows_affected())
}

pub async fn run_reconciliation(
    pool: &Pool,
    agent_home: &Path,
    retrieval: Option<RetrievalEndpoint>,
) -> anyhow::Result<bool> {
    let candidates = reconcile::list_candidates(
        pool,
        &CandidateQuery {
            limit: Some(15),
            ..Default::default()
        },
    )
    .await?;
    if candidates.is_empty() {
        return Ok(false);
    }

    let Either::Left(guard) = COGNITION_LOCK.try_acquire(pool.acquire().await?).await? else {
        return Ok(false);
    };
    let result = run_mcp_only_job(
        pool,
        agent_home,
        retrieval,
        "brain-reconciliation",
        "Brain semantic reconciliation",
        "consolidation",
        "brain:reconciliation",
        RECONCILE_PROMPT,
        &format!(
            "Call list_reconciliation_candidates to inspect {} semantically similar active memory \
             pairs. Compare each pair's scope, applicability, authority, and evidence; link \
             relationships or open inquiries where appropriate; and call \
             mark_reconciliation_reviewed for every evaluated pair.",
            candidates.len()
        ),
        &[
            "list_reconciliation_candidates",
            "mark_reconciliation_reviewed",
        ],
    )
    .await;
    let _ = guard.release_now().await;
    result?;
    Ok(true)
}

pub async fn run_synthesis(
    pool: &Pool,
    agent_home: &Path,
    retrieval: Option<RetrievalEndpoint>,
) -> anyhow::Result<bool> {
    let active_repos: i64 = sqlx::query_scalar(
        "SELECT COUNT(DISTINCT r.repository_id)
           FROM brain_memories m
           JOIN brain_revisions r ON r.memory_id = m.id AND r.revision = m.head_revision
          WHERE r.state = 'active' AND r.repository_id IS NOT NULL",
    )
    .fetch_one(pool)
    .await?;
    if active_repos < 2 {
        return Ok(false);
    }

    let Either::Left(guard) = COGNITION_LOCK.try_acquire(pool.acquire().await?).await? else {
        return Ok(false);
    };
    let result = run_mcp_only_job(
        pool,
        agent_home,
        retrieval,
        "brain-synthesis",
        "Brain cross-project synthesis & archival",
        "synthesis",
        "brain:synthesis",
        SYNTHESIS_PROMPT,
        "Review active memories across repositories using search_knowledge and list_episodes. \
         Synthesize transferable cross-project patterns with derived_from relations (never \
         replacing originating repo lessons or minting mandatory/user policy), queue \
         propose_ecosystem_rollout for clear portable tooling/CI improvements, and open \
         revalidation inquiries for stale repo claims.",
        &["propose_ecosystem_rollout"],
    )
    .await;
    let _ = guard.release_now().await;
    result?;
    Ok(true)
}

pub async fn run_investigation(
    pool: &Pool,
    agent_home: &Path,
    repos_root: &Path,
    pty: &Arc<PtyManager>,
    retrieval: Option<RetrievalEndpoint>,
) -> anyhow::Result<bool> {
    let open = inquiries::list(
        pool,
        ListInquiriesQuery {
            status: Some(inquiries::InquiryStatus::Open),
            limit: Some(5),
            ..Default::default()
        },
    )
    .await?;
    let Some(inquiry) = open.into_iter().next() else {
        return Ok(false);
    };

    let Either::Left(guard) = COGNITION_LOCK.try_acquire(pool.acquire().await?).await? else {
        return Ok(false);
    };
    let res = execute_investigation(pool, agent_home, repos_root, pty, retrieval, &inquiry).await;
    let _ = guard.release_now().await;
    res?;
    Ok(true)
}

async fn prepare_investigation_workdir(
    repos_root: &Path,
    scratch_dir: &Path,
    repository: Option<&str>,
) -> anyhow::Result<(PathBuf, Option<(PathBuf, PathBuf)>)> {
    let Some(repo) = repository else {
        return Ok((scratch_dir.to_path_buf(), None));
    };
    let canonical = repos_root.join(repo);
    if !canonical.join(".git").exists() {
        return Ok((scratch_dir.to_path_buf(), None));
    }
    let wt = scratch_dir.join("repo");
    let status = Command::new("git")
        .current_dir(&canonical)
        .args(["worktree", "add", "--detach"])
        .arg(&wt)
        .arg("HEAD")
        .status()
        .await?;
    if status.success() {
        Ok((wt.clone(), Some((canonical, wt))))
    } else {
        Ok((scratch_dir.to_path_buf(), None))
    }
}

async fn execute_investigation(
    pool: &Pool,
    agent_home: &Path,
    repos_root: &Path,
    pty: &Arc<PtyManager>,
    retrieval: Option<RetrievalEndpoint>,
    inquiry: &inquiries::InquirySummary,
) -> anyhow::Result<()> {
    let job = Arc::new(
        jobs::start(
            pool,
            "brain-investigation",
            &format!(
                "Brain inquiry: {}",
                inquiry.question.chars().take(60).collect::<String>()
            ),
            "inquiries",
            Some(1),
        )
        .await?,
    );
    let session_uuid = register_cognition_session(pool, job.id(), "investigation").await?;
    let _ = inquiries::update(
        pool,
        inquiry.id,
        UpdateInquiryInput {
            status: Some(inquiries::InquiryStatus::Investigating),
            priority: None,
            resolution: None,
            resolved_memory_id: None,
            append_evidence: vec![],
        },
    )
    .await;

    let scratch_base = if Path::new("/run/sulion").is_dir() {
        PathBuf::from("/run/sulion/brain-investigate")
    } else {
        agent_home.join(".cache/sulion-brain-investigate")
    };
    tokio::fs::create_dir_all(&scratch_base).await.ok();
    let scratch_dir = scratch_base.join(format!("inq-{}", inquiry.id.simple()));
    tokio::fs::create_dir_all(&scratch_dir).await?;

    // If the inquiry names a repository, mount an isolated detached git worktree
    // at HEAD so the user's active checkout is never touched.
    let (workdir, worktree_cleanup) =
        prepare_investigation_workdir(repos_root, &scratch_dir, inquiry.repository.as_deref())
            .await?;

    let mcp = BrainMcp::new(pool.clone(), "brain:investigation")
        .with_job_handle(job.clone())
        .with_cognition_session(session_uuid)
        .with_retrieval(retrieval);
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
    let address = listener.local_addr()?;
    let path = format!("/mcp/{}", Uuid::new_v4());
    let (router, config) = mcp.into_loopback_router(&path, vec![address.to_string()]);
    let shutdown = config.cancellation_token.clone().drop_guard();
    let mcp_url = format!("http://{address}{path}");

    let config_path = scratch_dir.join("brain-investigate.mcp.json");
    tokio::fs::write(
        &config_path,
        serde_json::to_vec(
            &json!({ "mcpServers": { "brain": { "type": "http", "url": mcp_url } } }),
        )?,
    )
    .await?;

    let brief = format!(
        "Investigate Brain inquiry `{}` (priority: {}, repository: {}).\n\
         Question: {}\n\
         Call get_inquiry(inquiry_id=\"{}\") first to inspect full context and evidence. \
         Verify claims against the current repository in `{}` using read-only inspection and \
         bounded commands. Record every finding via record_observation, update/create memories \
         citing the observation, and call resolve_inquiry when answered.",
        inquiry.id,
        format!("{:?}", inquiry.priority).to_ascii_lowercase(),
        inquiry.repository.as_deref().unwrap_or("global"),
        inquiry.question,
        inquiry.id,
        workdir.display(),
    );

    let container = active_devenv_container(pty).await;
    let outcome = tokio::select! {
        res = spawn_investigation_claude(agent_home, &workdir, &config_path, session_uuid, job.id(), &brief, container.as_deref()) => res,
        serve = async { axum::serve(listener, router).await } => {
            serve.context("serve Brain investigation MCP")?;
            bail!("Brain investigation MCP stopped early");
        }
    };
    drop(shutdown);

    if let Some((canonical, wt)) = worktree_cleanup {
        let _ = Command::new("git")
            .current_dir(&canonical)
            .args(["worktree", "remove", "--force"])
            .arg(&wt)
            .status()
            .await;
    }
    let _ = tokio::fs::remove_dir_all(&scratch_dir).await;

    match outcome {
        Ok(()) => {
            job.complete().await;
            Ok(())
        }
        Err(err) => {
            // Re-open inquiry if it was left investigating when the agent errored.
            let _ = sqlx::query(
                "UPDATE brain_inquiries SET status = 'open', updated_at = NOW()
                  WHERE id = $1 AND status = 'investigating'",
            )
            .bind(inquiry.id)
            .execute(pool)
            .await;
            job.fail(&err.to_string()).await;
            Err(err)
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_mcp_only_job(
    pool: &Pool,
    agent_home: &Path,
    retrieval: Option<RetrievalEndpoint>,
    job_name: &str,
    job_title: &str,
    cognition_kind: &str,
    actor: &str,
    system_prompt: &str,
    brief: &str,
    extra_tools: &[&str],
) -> anyhow::Result<()> {
    let job = Arc::new(jobs::start(pool, job_name, job_title, "items", None).await?);
    let session_uuid = register_cognition_session(pool, job.id(), cognition_kind).await?;

    let mcp = BrainMcp::new(pool.clone(), actor)
        .with_job_handle(job.clone())
        .with_cognition_session(session_uuid)
        .with_retrieval(retrieval);
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
    let address = listener.local_addr()?;
    let path = format!("/mcp/{}", Uuid::new_v4());
    let (router, config) = mcp.into_loopback_router(&path, vec![address.to_string()]);
    let shutdown = config.cancellation_token.clone().drop_guard();
    let mcp_url = format!("http://{address}{path}");

    let scratch = tempfile::tempdir()?;
    let mcp_cfg = tempfile::NamedTempFile::new()?;
    serde_json::to_writer(
        mcp_cfg.as_file(),
        &json!({ "mcpServers": { "brain": { "type": "http", "url": mcp_url } } }),
    )?;
    let allowed = SHARED_TOOL_NAMES
        .iter()
        .chain(extra_tools.iter())
        .map(|name| format!("mcp__brain__{name}"))
        .collect::<Vec<_>>()
        .join(",");

    let session_id = session_uuid.to_string();
    let session_name = format!("{job_title} #{}", job.id());
    let run_claude = async {
        let child = Command::new(agent_home.join(".local/bin/claude"))
            .args([
                "--setting-sources",
                "",
                "--print",
                brief,
                "--restricted",
                "--settings",
                r#"{"disableAllHooks":true}"#,
                "--strict-mcp-config",
                "--tools",
                "",
                "--allowedTools",
                &allowed,
                "--permission-prompts",
                "none",
                "--disable-slash-commands",
                "--session-id",
                &session_id,
                "--name",
                &session_name,
                "--system-prompt",
                system_prompt,
            ])
            .arg("--mcp-config")
            .arg(mcp_cfg.path())
            .current_dir(scratch.path())
            .env_clear()
            .env("HOME", agent_home)
            .env("PATH", "/usr/bin:/bin")
            .env("DISABLE_AUTOUPDATER", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .with_context(|| format!("launch Claude Code for {job_name}"))?;
        let output = tokio::time::timeout(COGNITION_TIMEOUT, child.wait_with_output())
            .await
            .with_context(|| format!("{job_name} timed out"))??;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            bail!(
                "{job_name} failed ({}): {}",
                output.status,
                stderr.trim().chars().take(300).collect::<String>()
            );
        }
        Ok::<(), anyhow::Error>(())
    };

    let outcome = tokio::select! {
        res = run_claude => res,
        serve = async { axum::serve(listener, router).await } => {
            serve.context("serve Brain cognition MCP")?;
            bail!("Brain cognition MCP stopped early");
        }
    };
    drop(shutdown);

    match outcome {
        Ok(()) => {
            job.complete().await;
            Ok(())
        }
        Err(err) => {
            job.fail(&err.to_string()).await;
            Err(err)
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn spawn_investigation_claude(
    agent_home: &Path,
    workdir: &Path,
    mcp_config_path: &Path,
    session_uuid: Uuid,
    job_id: i64,
    brief: &str,
    devenv_container: Option<&str>,
) -> anyhow::Result<()> {
    let claude_bin = agent_home.join(".local/bin/claude");
    let session_id = session_uuid.to_string();
    let session_name = format!("Brain investigation #{job_id}");

    let env_pairs = vec![
        ("HOME".to_owned(), agent_home.to_string_lossy().into_owned()),
        ("DISABLE_AUTOUPDATER".to_owned(), "1".to_owned()),
        // Mechanically block pushes; NO secret broker key is passed.
        ("GIT_CONFIG_COUNT".to_owned(), "1".to_owned()),
        (
            "GIT_CONFIG_KEY_0".to_owned(),
            "remote.origin.pushurl".to_owned(),
        ),
        (
            "GIT_CONFIG_VALUE_0".to_owned(),
            "disabled://brain-investigation".to_owned(),
        ),
    ];

    let args = vec![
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
        "--disallowedTools".to_owned(),
        "Edit,Write,NotebookEdit".to_owned(),
        "--disable-slash-commands".to_owned(),
        "--session-id".to_owned(),
        session_id,
        "--name".to_owned(),
        session_name,
        "--system-prompt".to_owned(),
        INVESTIGATE_PROMPT.to_owned(),
    ];

    let mut command = if let Some(container) = devenv_container {
        let mut cmd = Command::new("docker");
        cmd.args(["exec", "-i", "-w"])
            .arg(workdir)
            .args(["-u", "sulion"]);
        for (k, v) in &env_pairs {
            cmd.arg("-e").arg(format!("{k}={v}"));
        }
        cmd.arg(container).args(["nice", "-n", "10"]);
        cmd.args(&args);
        cmd
    } else {
        let mut cmd = Command::new(&args[0]);
        cmd.current_dir(workdir);
        for (k, v) in &env_pairs {
            cmd.env(k, v);
        }
        cmd.args(&args[1..]);
        cmd
    };

    let child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .context("launch Brain investigation Claude process")?;
    let output = tokio::time::timeout(COGNITION_TIMEOUT, child.wait_with_output())
        .await
        .context("Brain investigation timed out")??;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!(
            "Brain investigation failed ({}): {}",
            output.status,
            stderr.trim().chars().take(300).collect::<String>()
        );
    }
    Ok(())
}

async fn active_devenv_container(pty: &Arc<PtyManager>) -> Option<String> {
    if !std::env::var("SULION_DOCKER_MODE").is_ok_and(|m| m == "direct") {
        return None;
    }
    let status = pty.devenv_status().await?;
    if status.current_ident == DEFAULT_IDENT || status.current_ident.is_empty() {
        return None;
    }
    Some(container_name_for(&status.current_ident))
}

async fn register_cognition_session(pool: &Pool, job_id: i64, kind: &str) -> anyhow::Result<Uuid> {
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
         VALUES ($1, $2, $3)
         ON CONFLICT (session_uuid) DO NOTHING",
    )
    .bind(session_uuid)
    .bind(job_id)
    .bind(kind)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(session_uuid)
}
