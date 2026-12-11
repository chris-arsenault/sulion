//! Daily Brain reflection running a signed-in coding agent against the shared
//! `BrainMcp` service with observable cognition sessions and rolling 14-day
//! historical backfill. Always on in production; no feature flags.

use std::path::PathBuf;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use anyhow::{bail, Context};
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgAdvisoryLock;
use sqlx::Either;
use tokio::net::TcpListener;
use uuid::Uuid;

use crate::{db::Pool, ingest::jobs};

use super::activity::{self, BackfillStatus, BACKFILL_SLICE_DAYS, DAILY_WINDOW_DAYS};
use super::mcp::{BrainMcp, RetrievalEndpoint};

mod claude;
use claude::ClaudeCode;

const JOB_NAME: &str = "brain-reflection";
static REFLECTION_LOCK: LazyLock<PgAdvisoryLock> =
    LazyLock::new(|| PgAdvisoryLock::new("sulion/brain/reflection"));

#[derive(Debug, Default, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct ReflectionOptions {
    pub repository: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ReflectionSummary {
    pub job_id: i64,
    pub cognition_session_uuid: Uuid,
    pub memories_written: i64,
    pub episodes_written: i64,
    pub inquiries_opened: i64,
    pub turns_reviewed: i64,
    pub plan_events_reviewed: i64,
    pub deployments_reviewed: i64,
    pub backfill_complete: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct StartedReflection {
    pub job_id: i64,
    pub cognition_session_uuid: Uuid,
}

#[derive(Clone)]
pub struct Reflection {
    agent: ClaudeCode,
    retrieval: Option<RetrievalEndpoint>,
}

impl Reflection {
    pub fn from_env() -> anyhow::Result<Self> {
        let agent_home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .context("Brain reflection requires the coding agent's existing home directory")?;
        Self::new_with_retrieval(agent_home, RetrievalEndpoint::from_env())
    }

    pub fn new(agent_home: PathBuf) -> anyhow::Result<Self> {
        Self::new_with_retrieval(agent_home, None)
    }

    pub fn new_with_retrieval(
        agent_home: PathBuf,
        retrieval: Option<RetrievalEndpoint>,
    ) -> anyhow::Result<Self> {
        Ok(Self {
            agent: ClaudeCode::new(agent_home)?,
            retrieval,
        })
    }

    pub async fn run_if_due(&self, pool: &Pool) -> anyhow::Result<Option<ReflectionSummary>> {
        let Either::Left(guard) = REFLECTION_LOCK.try_acquire(pool.acquire().await?).await? else {
            return Ok(None);
        };
        let already_completed: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM ingest_jobs WHERE name = $1 AND status = 'completed'
                          AND finished_at >= date_trunc('day', now(), 'UTC'))",
        )
        .bind(JOB_NAME)
        .fetch_one(pool)
        .await?;
        let result = if already_completed {
            Ok(None)
        } else {
            self.run_locked(pool, ReflectionOptions::default())
                .await
                .map(Some)
        };
        guard.release_now().await?;
        result
    }

    /// Run one reflection pass synchronously, returning committed Postgres counts.
    pub async fn run_now(
        &self,
        pool: &Pool,
        options: ReflectionOptions,
    ) -> anyhow::Result<ReflectionSummary> {
        let Either::Left(guard) = REFLECTION_LOCK.try_acquire(pool.acquire().await?).await? else {
            bail!("a Brain reflection run is already in progress");
        };
        let result = self.run_locked(pool, options).await;
        guard.release_now().await?;
        result
    }

    /// Verify subscription, allocate job + cognition session, and spawn the
    /// reflection pass asynchronously (for short-timeout control-socket callers).
    pub async fn trigger_background(
        self,
        pool: Pool,
        options: ReflectionOptions,
    ) -> anyhow::Result<StartedReflection> {
        let Either::Left(guard) = REFLECTION_LOCK.try_acquire(pool.acquire().await?).await? else {
            bail!("a Brain reflection run is already in progress");
        };
        if let Err(err) = self.agent.verify_subscription().await {
            let _ = guard.release_now().await;
            return Err(err);
        }
        let job =
            Arc::new(jobs::start(&pool, JOB_NAME, "Brain daily reflection", "items", None).await?);
        let job_id = job.id();
        let cognition_session_uuid = register_cognition_session(&pool, job_id).await?;
        tokio::spawn(async move {
            let outcome = self
                .execute_job(&pool, job.clone(), cognition_session_uuid, &options)
                .await;
            match &outcome {
                Ok(_) => job.complete().await,
                Err(error) => {
                    tracing::warn!(%error, job_id, "Brain reflection failed");
                    job.fail(&error.to_string()).await;
                }
            }
            let _ = guard.release_now().await;
        });
        Ok(StartedReflection {
            job_id,
            cognition_session_uuid,
        })
    }

    async fn run_locked(
        &self,
        pool: &Pool,
        options: ReflectionOptions,
    ) -> anyhow::Result<ReflectionSummary> {
        self.agent.verify_subscription().await?;
        let job =
            Arc::new(jobs::start(pool, JOB_NAME, "Brain daily reflection", "items", None).await?);
        let cognition_session_uuid = register_cognition_session(pool, job.id()).await?;
        let outcome = self
            .execute_job(pool, job.clone(), cognition_session_uuid, &options)
            .await;
        match &outcome {
            Ok(_) => job.complete().await,
            Err(error) => job.fail(&error.to_string()).await,
        }
        outcome
    }

    async fn execute_job(
        &self,
        pool: &Pool,
        job: Arc<jobs::JobHandle>,
        cognition_session_uuid: Uuid,
        options: &ReflectionOptions,
    ) -> anyhow::Result<ReflectionSummary> {
        let job_id = job.id();
        let backfill = activity::backfill_status(pool).await?;
        let mcp = BrainMcp::new(pool.clone(), "brain:reflection")
            .with_job_handle(job)
            .with_retrieval(self.retrieval.clone());
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
        let address = listener.local_addr()?;
        let path = format!("/mcp/{}", Uuid::new_v4());
        let (router, config) = mcp.into_loopback_router(&path, vec![address.to_string()]);
        let shutdown = config.cancellation_token.clone().drop_guard();
        let url = format!("http://{address}{path}");
        let brief = build_brief(options, &backfill);

        let outcome = tokio::select! {
            outcome = self.agent.reflect(&url, cognition_session_uuid, job_id, &brief) => outcome,
            result = async { axum::serve(listener, router).await } => {
                result.context("serve private Brain tools")?;
                bail!("private Brain tools stopped before the agent finished");
            }
        };
        drop(shutdown);
        outcome?;
        summarize_job(pool, job_id, cognition_session_uuid).await
    }
}

fn build_brief(options: &ReflectionOptions, backfill: &BackfillStatus) -> String {
    let scope = match &options.repository {
        Some(repo) => format!("Focus on repository `{repo}`."),
        None => "Review development activity across all repositories.".to_owned(),
    };
    let daily = format!(
        "Part 1 — Daily window (last {DAILY_WINDOW_DAYS} days): {scope} \
         Call list_activity_leads (default window, only_unreviewed: true) to review recent user \
         follow-ups/corrections, error turns, substantive plan changes, deployment outcomes, and \
         open inquiries. Check existing Brain knowledge and episodes before writing so you revise, \
         link, or extend instead of duplicating. Group multi-turn arcs (approach -> correction -> \
         revision, multi-item reviews, failure -> recovery) into first-class episodes with \
         upsert_episode and derive memories from them. Open inquiries with open_inquiry for failed \
         deployments, unexplained regressions, or conflicting claims. Mark finished turns, \
         plan_events, and deployments via mark_reviewed."
    );
    match (backfill.next_slice_since, backfill.next_slice_until) {
        (Some(since), Some(until)) if !backfill.complete => format!(
            "{daily}\n\n\
             Part 2 — Historical backfill slice ({BACKFILL_SLICE_DAYS}-day window from {} to {}): \
             After completing Part 1, call list_activity_leads with since=\"{}\" and until=\"{}\" \
             (only_unreviewed: true). Focus on durable high-signal items from that window: \
             architectural decisions, user corrections, plan boundary changes, and failed \
             deployments. Set accurate valid_from timestamps for historical knowledge and call \
             open_inquiry if an older claim may have drifted in current code. When finished with \
             this slice, call advance_backfill_cursor with covered_through=\"{}\".",
            since.to_rfc3339(),
            until.to_rfc3339(),
            since.to_rfc3339(),
            until.to_rfc3339(),
            since.to_rfc3339(),
        ),
        _ => daily,
    }
}

async fn register_cognition_session(pool: &Pool, job_id: i64) -> anyhow::Result<Uuid> {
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
         VALUES ($1, $2, 'reflection')
         ON CONFLICT (session_uuid) DO NOTHING",
    )
    .bind(session_uuid)
    .bind(job_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(session_uuid)
}

async fn summarize_job(
    pool: &Pool,
    job_id: i64,
    cognition_session_uuid: Uuid,
) -> anyhow::Result<ReflectionSummary> {
    let (
        memories_written,
        episodes_written,
        inquiries_opened,
        turns_reviewed,
        plan_events_reviewed,
        deployments_reviewed,
    ): (i64, i64, i64, i64, i64, i64) = sqlx::query_as(
        "SELECT
            (SELECT count(*) FROM brain_revisions WHERE reflection_job_id = $1),
            (SELECT count(*) FROM brain_episodes WHERE reflection_job_id = $1),
            (SELECT count(*) FROM brain_inquiries WHERE reflection_job_id = $1),
            (SELECT count(*) FROM brain_reviewed_turns WHERE reflection_job_id = $1),
            (SELECT count(*) FROM brain_reviewed_plan_events WHERE reflection_job_id = $1),
            (SELECT count(*) FROM brain_reviewed_deployments WHERE reflection_job_id = $1)",
    )
    .bind(job_id)
    .fetch_one(pool)
    .await?;
    let backfill = activity::backfill_status(pool).await?;
    Ok(ReflectionSummary {
        job_id,
        cognition_session_uuid,
        memories_written,
        episodes_written,
        inquiries_opened,
        turns_reviewed,
        plan_events_reviewed,
        deployments_reviewed,
        backfill_complete: backfill.complete,
    })
}

pub(crate) fn start(pool: Pool) {
    if cfg!(feature = "integration-tests") {
        return;
    }
    match Reflection::from_env() {
        Ok(reflection) => {
            tokio::spawn(async move {
                let mut tick = tokio::time::interval(Duration::from_secs(15 * 60));
                tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                loop {
                    tick.tick().await;
                    if let Err(error) = reflection.run_if_due(&pool).await {
                        tracing::warn!(%error, "Brain daily reflection failed");
                    }
                }
            });
        }
        Err(error) => tracing::warn!(%error, "Brain daily reflection could not start"),
    }
}
