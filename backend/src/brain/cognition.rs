//! Unified Brain background cognition runners and scheduler:
//! - Daily reflection & 14-day rolling backfill (Phase 2)
//! - Semantic reconciliation & conflict classification (Phase 3)
//! - Active inquiry investigation with read-only repo/execution verification (Phase 5)
//! - Cross-project synthesis, revalidation & stale archival (Phase 6)
//!
//! All four run enabled by default in production (no feature flags), honor
//! `brain_job_schedules` pause/cadence/manual-trigger controls from Postgres,
//! and execute under Postgres advisory locks so foreground work stays responsive.

use super::inquiries::{self, ListInquiriesQuery, UpdateInquiryInput};
use super::reconcile::{self, CandidateQuery};
use super::reflection::{self, ReflectionOptions};
use super::schedules;
use crate::{
    background::{self, Job},
    db::Pool,
    ingest::jobs,
    AppState,
};
use chrono::Utc;
use sqlx::{postgres::PgAdvisoryLock, Either};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

static COGNITION_LOCK: LazyLock<PgAdvisoryLock> =
    LazyLock::new(|| PgAdvisoryLock::new("sulion/brain/cognition"));

const SCHEDULER_TICK: Duration = Duration::from_secs(60);

const RECONCILE_PROMPT: &str = concat!(
    "You are Sulion Brain's reconciliation agent. Compare semantically similar active memories ",
    "returned by sulion brain candidates --tenant personal.\n\n",
    "Rules:\n",
    "1. Similarity proposes candidates only — NEVER treat similarity as equivalence or authority.\n",
    "2. Inspect both memories with sulion brain get --tenant personal (including evidence, scope, applicability, and authority).\n",
    "3. Choose the exact semantic relationship via sulion brain link --tenant personal: equivalent, reinforces, complements, ",
    "specializes, refines, contradicts, supersedes, or derived_from.\n",
    "4. Preserve local/repository exceptions: never widen a scoped correction or override higher ",
    "authority (user/project) with observation/inference.\n",
    "5. If two memories genuinely conflict and cannot be reconciled by scope/authority, record a ",
    "`contradicts` link AND call sulion brain inquiry open --tenant personal so active cognition or the user resolves it.\n",
    "6. Always call sulion brain review-pair --tenant personal for each pair you finish evaluating."
);

const INVESTIGATE_PROMPT: &str = concat!(
    "You are Sulion Brain's active investigation agent. You are running in a READ-ONLY isolated ",
    "checkout with NO secret access and NO push capability.\n\n",
    "Rules:\n",
    "1. Investigate the assigned Brain inquiry using repository files, `git log`/`git show`, ",
    "sulion brain ci-status --tenant personal (for polled GitHub Actions CI state and DORA deployment outcomes ",
    "in Postgres without needing GitHub credentials), and safe read-only verification commands ",
    "(e.g., `cargo check`, `cargo test` in scratch, `rg`).\n",
    "2. Do NOT modify tracked files in the user's active workspaces and do NOT attempt pushes or ",
    "network/production writes.\n",
    "3. Record every verified finding with sulion brain observe --tenant personal (repository_observation for ",
    "code/git findings with commit_sha + file_path; execution_observation for command/test outcomes ",
    "with command + exit_code + output_excerpt).\n",
    "4. Create or revise Brain memories citing those observation IDs (kind='repository_observation' ",
    "or 'execution_observation', role='verification' or 'contradiction'). Lead every memory body ",
    "with the verified conclusion/rule in 1-2 sentences, keeping mutable commit/deploy snapshots ",
    "separate or time-bounded with valid_until.\n",
    "5. Call sulion brain inquiry resolve --tenant personal with a concise evidence-grounded resolution and resolved_memory_id when ",
    "resolved (or leave open with added evidence if still inconclusive)."
);

const SYNTHESIS_PROMPT: &str = concat!(
    "You are Sulion Brain's cross-project synthesis and maintenance agent.\n\n",
    "Rules:\n",
    "1. Review recent active memories across repositories via sulion brain search --tenant personal and sulion brain episode list --tenant personal.\n",
    "2. When 2+ repositories share a durable engineering pattern, lesson, or antipattern, synthesize ",
    "a transferable global or collection memory citing the originating repository memories via ",
    "evidence (kind='memory', role='derivation') and sulion brain link --tenant personal (kind='derived_from'). Lead the ",
    "body with the actionable transferable rule/practice in the first 1-2 sentences, then list the ",
    "originating repository examples below.\n",
    "3. NEVER replace or delete the originating repository-specific lessons, and NEVER mint ",
    "mandatory=true or user/project authority on synthesized patterns.\n",
    "4. When a repository-scoped engineering fact looks stale against newer commits or superseded ",
    "work, call sulion brain inquiry open --tenant personal for targeted revalidation or archive clearly obsolete inferred blurbs.\n",
    "5. If a pattern is clearly a portable tooling/build/linter/CI convention ready for peer repos, ",
    "you may call sulion brain propose-rollout --tenant personal citing the synthesized memory_id."
);

pub fn start(state: Arc<AppState>) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(SCHEDULER_TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tick.tick().await;
            if state.node_control.first_available_node().await.is_err() {
                continue;
            }
            if let Err(error) = run_scheduler_tick(&state).await {
                tracing::warn!(%error,"Brain scheduler tick failed");
            }
        }
    });
}

async fn run_scheduler_tick(state: &AppState) -> anyhow::Result<()> {
    let pool = &state.pool;
    let Either::Left(_guard) = COGNITION_LOCK.try_acquire(pool.acquire().await?).await? else {
        return Ok(());
    };
    if sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM brain_cognition_sessions b
          JOIN pty_sessions p ON p.id=b.session_uuid
          WHERE p.state='live' AND b.kind<>'maintenance')",
    )
    .fetch_one(pool)
    .await?
    {
        return Ok(());
    }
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

        let repo: Option<String> = if manual {
            sqlx::query_scalar("SELECT requested_repo FROM brain_job_schedules WHERE job_kind=$1")
                .bind(&sched.job_kind)
                .fetch_one(pool)
                .await?
        } else {
            None
        };
        if manual {
            schedules::clear_manual_trigger(pool, &sched.job_kind).await?;
        }
        let ran = match sched.job_kind.as_str() {
            "reflection" => {
                reflection::run(state, ReflectionOptions { repository: repo }).await?;
                true
            }
            "reconciliation" => run_reconciliation(state).await?,
            "synthesis" => run_synthesis(state).await?,
            "investigation" => run_investigation(state).await?,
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
           FROM visible_memories('personal') m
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

async fn run_reconciliation(state: &AppState) -> anyhow::Result<bool> {
    let pool = &state.pool;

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

    let result = run_job(state,
        "brain-reconciliation",
        "Brain semantic reconciliation",
        "consolidation",

        RECONCILE_PROMPT,
        &format!(
            "Call sulion brain candidates --tenant personal to inspect {} semantically similar active memory \
             pairs. Compare each pair's scope, applicability, authority, and evidence; link \
             relationships or open inquiries where appropriate; and call \
             sulion brain review-pair --tenant personal for every evaluated pair.",
            candidates.len()
        ),

    )
    .await;

    result?;
    Ok(true)
}

async fn run_synthesis(state: &AppState) -> anyhow::Result<bool> {
    let pool = &state.pool;

    let active_repos: i64 = sqlx::query_scalar(
        "SELECT COUNT(DISTINCT r.repository_id)
           FROM visible_memories('personal') m
           JOIN brain_revisions r ON r.memory_id = m.id AND r.revision = m.head_revision
          WHERE r.state = 'active' AND r.repository_id IS NOT NULL",
    )
    .fetch_one(pool)
    .await?;
    if active_repos < 2 {
        return Ok(false);
    }

    let result = run_job(state,
        "brain-synthesis",
        "Brain cross-project synthesis & archival",
        "synthesis",

        SYNTHESIS_PROMPT,
        "Review active memories across repositories using sulion brain search --tenant personal and sulion brain episode list --tenant personal. \
         Synthesize transferable cross-project patterns with derived_from relations (never \
         replacing originating repo lessons or minting mandatory/user policy), queue \
         sulion brain propose-rollout --tenant personal for clear portable tooling/CI improvements, and open \
         revalidation inquiries for stale repo claims.",
    )
    .await;

    result?;
    Ok(true)
}

async fn run_investigation(state: &AppState) -> anyhow::Result<bool> {
    let pool = &state.pool;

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

    execute_investigation(state, &inquiry).await?;
    Ok(true)
}

async fn execute_investigation(
    state: &AppState,
    inquiry: &inquiries::InquirySummary,
) -> anyhow::Result<()> {
    let pool = &state.pool;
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
    let session_uuid = background::register(pool, job.id(), "investigation").await?;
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

    let brief = format!(
        "Investigate Brain inquiry `{}` (priority: {}, repository: {}).\n\
         Question: {}\n\
         Call sulion brain inquiry get --tenant personal {} first to inspect full context and evidence. \
         Verify claims against the current repository in `{}` using read-only inspection and \
         bounded commands. Record every finding via sulion brain observe --tenant personal, update/create memories \
         citing the observation, and call sulion brain inquiry resolve --tenant personal when answered.",
        inquiry.id,
        format!("{:?}", inquiry.priority).to_ascii_lowercase(),
        inquiry.repository.as_deref().unwrap_or("global"),
        inquiry.question,
        inquiry.id,
        ".",
    );
    let outcome = background::launch(
        state,
        session_uuid,
        inquiry.repository.as_deref(),
        None,
        Job {
            role: "investigation".into(),
            system: INVESTIGATE_PROMPT.into(),
            prompt: brief,
        },
    )
    .await;
    if let Err(error) = outcome {
        sqlx::query("UPDATE brain_inquiries SET status='open',updated_at=NOW() WHERE id=$1 AND status='investigating'").bind(inquiry.id).execute(pool).await?;
        job.fail(&error.to_string()).await;
        return Err(error);
    }
    job.complete().await;
    Ok(())
}

pub(super) async fn run_job(
    state: &AppState,
    name: &str,
    title: &str,
    kind: &str,
    system: &str,
    prompt: &str,
) -> anyhow::Result<()> {
    let job = jobs::start(&state.pool, name, title, "items", None).await?;
    let result = async {
        let id = background::register(&state.pool, job.id(), kind).await?;
        background::launch(
            state,
            id,
            None,
            None,
            Job {
                role: kind.into(),
                system: system.into(),
                prompt: prompt.into(),
            },
        )
        .await
    }
    .await;
    match result {
        Ok(_) => {
            job.complete().await;
            Ok(())
        }
        Err(error) => {
            job.fail(&error.to_string()).await;
            Err(error)
        }
    }
}
