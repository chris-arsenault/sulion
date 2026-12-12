//! Background maintenance scheduler running on the development node.
//!
//! Always enabled in production (no feature flags; skipped only under
//! `cfg!(feature = "integration-tests")`). Every 60 seconds:
//! - Reaps orphaned `sulion/maint*` worktrees whose notifications are closed
//!   and that have no live PTY attached.
//! - Dispatches any explicit operator-triggered retry requests promptly.
//!
//! Every 15 minutes:
//! 1. Reconciles GitHub Actions outcomes for pending bot pushes (trips circuit
//!    breakers on regressions, promotes green Brain canaries).
//! 2. Runs at most one maintenance task per tick in priority order:
//!    (a) 2h red-CI healer -> (b) 14-day stale-deploy exerciser ->
//!    (c) Brain ecosystem propagation -> (d) staggered package updates.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use uuid::Uuid;

use crate::db::Pool;
use crate::pty::PtyManager;
use crate::worktree::WorkspaceManager;

use super::{ci_heal, ecosystem, packages, retry, MaintenanceRunner};

const FAST_POLL_INTERVAL: Duration = Duration::from_secs(60);
const FULL_TICK_INTERVAL: Duration = Duration::from_secs(15 * 60);

pub fn start(
    pool: Pool,
    repos_root: PathBuf,
    workspace_state: Arc<WorkspaceManager>,
    pty: Arc<PtyManager>,
    node_id: Uuid,
) {
    if cfg!(feature = "integration-tests") {
        return;
    }
    let runner = match MaintenanceRunner::new(pool, repos_root, workspace_state, pty, node_id) {
        Ok(r) => r,
        Err(error) => {
            tracing::warn!(%error, "maintenance bot scheduler could not start");
            return;
        }
    };
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(FAST_POLL_INTERVAL);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut last_full_tick = Instant::now();
        // Wait one fast-poll interval after node boot so repo_state & devenv finish initial sync.
        tick.tick().await;
        loop {
            tick.tick().await;
            match runner.reap_stale_maintenance_worktrees().await {
                Ok(count) if count > 0 => {
                    tracing::info!(count, "reaped stale maintenance worktrees");
                }
                Ok(_) => {}
                Err(error) => {
                    tracing::warn!(%error, "reap stale maintenance worktrees failed");
                }
            }

            match retry::dispatch_next_retry(&runner).await {
                Ok(true) => continue,
                Ok(false) => {}
                Err(error) => {
                    tracing::warn!(%error, "dispatch maintenance retry request failed");
                }
            }

            if last_full_tick.elapsed() >= FULL_TICK_INTERVAL {
                last_full_tick = Instant::now();
                run_tick(&runner).await;
            }
        }
    });
}

async fn run_tick(runner: &MaintenanceRunner) {
    if let Err(error) = ci_heal::reconcile_pending_push_outcomes(runner.pool()).await {
        tracing::warn!(%error, "reconcile maintenance push CI outcomes failed");
    }

    match ci_heal::run_next_red_ci_heal(runner).await {
        Ok(Some(outcome)) => {
            tracing::info!(
                run_id = %outcome.run_id,
                status = %outcome.status,
                "completed red-CI heal maintenance run"
            );
            return;
        }
        Ok(None) => {}
        Err(error) => {
            tracing::warn!(%error, "red-CI heal maintenance run failed");
            return;
        }
    }

    match ci_heal::exercise_next_stale_deploy(runner.pool(), runner.repos_root()).await {
        Ok(Some(repo)) => {
            tracing::info!(%repo, "exercised stale deployment");
            return;
        }
        Ok(None) => {}
        Err(error) => {
            tracing::warn!(%error, "stale deployment exercise failed");
        }
    }

    match ecosystem::run_next_step(runner).await {
        Ok(Some(outcome)) => {
            tracing::info!(
                run_id = %outcome.run_id,
                status = %outcome.status,
                "completed Brain ecosystem propagation run"
            );
            return;
        }
        Ok(None) => {}
        Err(error) => {
            tracing::warn!(%error, "Brain ecosystem propagation run failed");
            return;
        }
    }

    match packages::run_next_due(runner).await {
        Ok(Some(outcome)) => {
            tracing::info!(
                run_id = %outcome.run_id,
                status = %outcome.status,
                "completed package-update maintenance run"
            );
        }
        Ok(None) => {}
        Err(error) => {
            tracing::warn!(%error, "package-update maintenance run failed");
        }
    }
}
