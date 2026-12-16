//! Background maintenance scheduler on the control plane.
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

#[derive(Debug, serde::Deserialize, serde::Serialize)]
pub struct Prepared {
    pub session: Uuid,
    pub workspace: Uuid,
    pub repo: String,
    pub prompt: String,
}

pub fn start(state: Arc<crate::AppState>) {
    tokio::spawn(async move {
        let mut last = Instant::now();
        loop {
            tokio::time::sleep(FAST_POLL_INTERVAL).await;
            let Ok(node) = state.node_control.first_available_node().await else {
                continue;
            };
            let full = last.elapsed() >= FULL_TICK_INTERVAL;
            if full {
                last = Instant::now();
            }
            let tick = async {
                let result = state
                    .node_control
                    .request(
                        node,
                        crate::node_protocol::NodeRequestKind::MaintenanceTick,
                        serde_json::json!(full),
                    )
                    .await?;
                if let Some(p) = serde_json::from_value::<Option<Prepared>>(result)? {
                    crate::background::launch(
                        &state,
                        p.session,
                        Some(&p.repo),
                        Some((node, p.workspace)),
                        crate::background::Job {
                            role: "maintenance".into(),
                            system: super::runner::BOT_SYSTEM_PROMPT.into(),
                            prompt: p.prompt,
                        },
                    )
                    .await?;
                }
                Ok::<_, anyhow::Error>(())
            }
            .await;
            if let Err(error) = tick {
                tracing::warn!(%error,"maintenance tick failed");
            }
        }
    });
}

// Keep Git, the worktree lifetime and the push gate on the node. Return the
// prepared worktree to the controller before waiting for the finite session.
pub async fn prepare(
    pool: Pool,
    repos_root: PathBuf,
    workspace_state: Arc<WorkspaceManager>,
    pty: Arc<PtyManager>,
    node_id: Uuid,
    full: bool,
) -> anyhow::Result<Option<Prepared>> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let runner = MaintenanceRunner::new(pool, repos_root, workspace_state, pty, node_id, tx);
    tokio::spawn(async move {
        if let Err(error) = runner.reap_stale_maintenance_worktrees().await {
            tracing::warn!(%error,"maintenance cleanup failed");
        }
        match retry::dispatch_next_retry(&runner).await {
            Ok(false) if full => run_tick(&runner).await,
            Err(error) => tracing::warn!(%error,"maintenance retry failed"),
            _ => {}
        }
    });
    Ok(rx.await.ok())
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
