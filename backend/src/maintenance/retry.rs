//! Maintenance workspace garbage collection and operator-triggered bot retries.

use anyhow::{anyhow, ensure};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use crate::db::Pool;
use crate::notifications::{
    self, CreateNotification, NotificationSeverity, NotificationState, NotificationView,
};

use super::{ci_heal, ecosystem, packages, MaintenanceRunner, RunSpec};

/// Returns `true` only when `workspace_id` is a preserved maintenance worktree
/// whose run is no longer running, has no open/acknowledged notifications, and
/// has no live PTY attached. Human-created workspaces always return `false`.
pub async fn can_safely_cleanup_maintenance_workspace(
    pool: &Pool,
    workspace_id: Uuid,
) -> anyhow::Result<bool> {
    let ok: bool = sqlx::query_scalar(
        "SELECT EXISTS (
             SELECT 1
               FROM workspaces w
              WHERE w.id = $1
                AND w.state = 'active'
                AND w.kind = 'worktree'
                AND w.branch_name LIKE 'sulion/maint%'
                AND EXISTS (
                    SELECT 1 FROM maintenance_runs r
                     WHERE r.workspace_id = w.id
                       AND r.status <> 'running'
                )
                AND NOT EXISTS (
                    SELECT 1 FROM notifications n
                     WHERE n.workspace_id = w.id
                       AND n.state IN ('open', 'acknowledged')
                )
                AND NOT EXISTS (
                    SELECT 1 FROM pty_sessions p
                     WHERE p.workspace_id = w.id
                       AND p.state = 'live'
                )
         )",
    )
    .bind(workspace_id)
    .fetch_one(pool)
    .await?;
    Ok(ok)
}

/// Lists active maintenance worktrees on disk that are no longer needed:
/// - created under `sulion/maint%` and tied to a finished maintenance run (or a
///   crashed `running` run older than 2 hours),
/// - have no `open` or `acknowledged` notification pointing at them, and
/// - have no `live` PTY session attached.
pub async fn list_reapable_maintenance_workspaces(pool: &Pool) -> anyhow::Result<Vec<Uuid>> {
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT w.id
           FROM workspaces w
          WHERE w.state = 'active'
            AND w.kind = 'worktree'
            AND w.branch_name LIKE 'sulion/maint%'
            AND EXISTS (
                SELECT 1 FROM maintenance_runs r
                 WHERE r.workspace_id = w.id
                   AND (
                       r.status <> 'running'
                       OR r.started_at < NOW() - INTERVAL '2 hours'
                   )
            )
            AND NOT EXISTS (
                SELECT 1 FROM notifications n
                 WHERE n.workspace_id = w.id
                   AND n.state IN ('open', 'acknowledged')
            )
            AND NOT EXISTS (
                SELECT 1 FROM pty_sessions p
                 WHERE p.workspace_id = w.id
                   AND p.state = 'live'
            )
          ORDER BY w.created_at ASC
          LIMIT 25",
    )
    .fetch_all(pool)
    .await?;
    Ok(ids)
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct RetryRequestView {
    pub id: Uuid,
    pub bot_kind: String,
    pub repo_name: String,
    pub notification_id: Option<Uuid>,
    pub prior_run_id: Option<Uuid>,
    pub run_url: Option<String>,
    pub requested_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
    pub error: Option<String>,
}

/// Resolves the target bot kind for a retryable notification.
pub fn infer_retry_bot_kind(notification: &NotificationView) -> Option<String> {
    if let Some(kind) = notification
        .details_json
        .get("bot_kind")
        .and_then(|v| v.as_str())
    {
        if matches!(kind, "ci_heal" | "package_updates" | "ecosystem_port") {
            return Some(kind.to_owned());
        }
    }
    let kind = notification.kind.as_str();
    if kind.starts_with("ci_heal") || kind == "ci_regression" || kind == "maintenance_ci_regression"
    {
        return Some("ci_heal".to_owned());
    }
    if kind.starts_with("package_update") {
        return Some("package_updates".to_owned());
    }
    if kind.starts_with("ecosystem_port") {
        return Some("ecosystem_port".to_owned());
    }
    None
}

/// Marks a blocked/failed maintenance notification resolved, clears the prior
/// run's dedupe lock and 24h circuit-breaker contribution for that `(repo, bot)`,
/// and inserts a durable retry request polled by the dev node.
pub async fn queue_retry_for_notification(
    pool: &Pool,
    notification: &NotificationView,
) -> anyhow::Result<(NotificationView, RetryRequestView)> {
    let repo_name = notification
        .repo_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("notification has no repository to retry"))?;

    let prior_run_id: Option<Uuid> = notification
        .details_json
        .get("run_id")
        .and_then(|v| v.as_str())
        .and_then(|s| Uuid::parse_str(s).ok());

    let bot_kind = match infer_retry_bot_kind(notification) {
        Some(k) => k,
        None => {
            let from_run: Option<String> = match prior_run_id {
                Some(run_id) => {
                    sqlx::query_scalar("SELECT bot_kind FROM maintenance_runs WHERE id = $1")
                        .bind(run_id)
                        .fetch_optional(pool)
                        .await?
                }
                None => None,
            };
            from_run
                .filter(|k| matches!(k.as_str(), "ci_heal" | "package_updates" | "ecosystem_port"))
                .ok_or_else(|| {
                    anyhow!(
                        "notification kind `{}` is not a retryable maintenance bot run",
                        notification.kind
                    )
                })?
        }
    };

    ensure!(
        matches!(
            bot_kind.as_str(),
            "ci_heal" | "package_updates" | "ecosystem_port"
        ),
        "unsupported retry bot kind `{bot_kind}`"
    );

    let mut run_url = notification.run_url.clone();
    if run_url.is_none() && bot_kind == "ci_heal" {
        run_url =
            sqlx::query_scalar("SELECT ci_run_url FROM repo_runtime_state WHERE repo_name = $1")
                .bind(repo_name)
                .fetch_optional(pool)
                .await?
                .flatten();
    }

    // Clear prior blocked/failed runs for this (repo, bot_kind) in the last 24h
    // (plus the exact prior run) so the retry is neither deduped by trigger_key
    // nor blocked by the 24h circuit breaker.
    sqlx::query(
        "UPDATE maintenance_runs
            SET status = 'retried',
                trigger_key = trigger_key || ':retried:' || id::text
          WHERE (id = $1 OR (repo_name = $2 AND bot_kind = $3 AND started_at >= NOW() - INTERVAL '24 hours'))
            AND status IN ('blocked', 'failed')",
    )
    .bind(prior_run_id)
    .bind(repo_name)
    .bind(&bot_kind)
    .execute(pool)
    .await?;

    // If a post-push CI regression tripped the 24h breaker for this repo, clear
    // its actions_outcome flag on explicit human retry of ci_heal.
    if bot_kind == "ci_heal" {
        sqlx::query(
            "UPDATE maintenance_runs
                SET actions_outcome = NULL
              WHERE repo_name = $1
                AND status = 'pushed'
                AND actions_outcome = 'failed'
                AND finished_at >= NOW() - INTERVAL '24 hours'",
        )
        .bind(repo_name)
        .execute(pool)
        .await?;
    }

    let updated = notifications::update_state(pool, notification.id, NotificationState::Resolved)
        .await?
        .ok_or_else(|| anyhow!("notification disappeared during retry"))?;

    let req_id = Uuid::new_v4();
    let req: RetryRequestView = sqlx::query_as(
        "INSERT INTO maintenance_retry_requests (
             id, bot_kind, repo_name, notification_id, prior_run_id, run_url
         )
         VALUES ($1, $2, $3, $4, $5, $6)
         RETURNING id, bot_kind, repo_name, notification_id, prior_run_id,
                   run_url, requested_at, started_at, completed_at, error",
    )
    .bind(req_id)
    .bind(&bot_kind)
    .bind(repo_name)
    .bind(notification.id)
    .bind(prior_run_id)
    .bind(&run_url)
    .fetch_one(pool)
    .await?;

    Ok((updated, req))
}

/// Claims and dispatches at most one pending operator retry request on the dev node.
pub async fn dispatch_next_retry(runner: &MaintenanceRunner) -> anyhow::Result<bool> {
    let claimed: Option<RetryRequestView> = sqlx::query_as(
        "WITH next_req AS (
             SELECT id FROM maintenance_retry_requests
              WHERE started_at IS NULL AND completed_at IS NULL
              ORDER BY requested_at ASC
              LIMIT 1
              FOR UPDATE SKIP LOCKED
         )
         UPDATE maintenance_retry_requests r
            SET started_at = NOW()
           FROM next_req
          WHERE r.id = next_req.id
         RETURNING r.id, r.bot_kind, r.repo_name, r.notification_id, r.prior_run_id,
                   r.run_url, r.requested_at, r.started_at, r.completed_at, r.error",
    )
    .fetch_optional(runner.pool())
    .await?;

    let Some(req) = claimed else {
        return Ok(false);
    };

    let outcome = match req.bot_kind.as_str() {
        "ci_heal" => {
            ci_heal::run_ci_heal_for_repo(runner, &req.repo_name, req.run_url.as_deref()).await
        }
        "package_updates" => packages::run_for_repo(runner, &req.repo_name).await,
        "ecosystem_port" => {
            ecosystem::retry_for_repo(runner, &req.repo_name, req.prior_run_id).await
        }
        other => Err(anyhow!("unknown retry bot_kind `{other}`")),
    };

    let err_msg = outcome.as_ref().err().map(|e| format!("{e:#}"));
    sqlx::query(
        "UPDATE maintenance_retry_requests
            SET completed_at = NOW(),
                error = $2
          WHERE id = $1",
    )
    .bind(req.id)
    .bind(&err_msg)
    .execute(runner.pool())
    .await?;

    if let Err(err) = outcome {
        tracing::warn!(
            retry_id = %req.id,
            bot = %req.bot_kind,
            repo = %req.repo_name,
            %err,
            "operator maintenance retry failed"
        );
    }
    Ok(true)
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn notify_push_gate_blocked(
    pool: &Pool,
    run_id: Uuid,
    session_uuid: Uuid,
    workspace_id: Uuid,
    spec: &RunSpec,
    reason: &str,
    head_sha: &str,
    inspection: &Option<super::gate::DiffInspection>,
) -> anyhow::Result<()> {
    notifications::create_or_update(
        pool,
        CreateNotification {
            kind: format!("{}_gate_blocked", spec.bot_kind.as_str()),
            severity: NotificationSeverity::ActionRequired,
            repo_name: Some(spec.repo_name.clone()),
            workspace_id: Some(workspace_id),
            session_uuid: Some(session_uuid),
            run_url: spec.run_url.clone(),
            brain_memory_id: spec.brain_memory_id,
            title: format!(
                "Push gate blocked {} on {}",
                spec.bot_kind.as_str(),
                spec.repo_name
            ),
            summary: reason.to_owned(),
            details_json: json!({
                "run_id": run_id,
                "bot_kind": spec.bot_kind.as_str(),
                "head_sha": head_sha,
                "inspection": inspection,
            }),
            dedupe_key: Some(spec.dedupe_key.clone()),
        },
    )
    .await?;
    Ok(())
}
