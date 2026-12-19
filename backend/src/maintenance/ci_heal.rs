//! Bot 2 — Red CI healer, post-push CI regression watcher, and 14-day stale
//! deployment exerciser.

use std::path::Path;
use std::time::Duration as StdDuration;

use anyhow::{bail, Context};
use chrono::{Duration, Utc};
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;

use crate::db::Pool;
use crate::notifications::{self, CreateNotification, NotificationSeverity};
use crate::repo_ci::{self, GITHUB_API_BASE};
use crate::secret_pty;

use super::eligibility::list_repo_eligibility;
use super::runner::{MaintenanceRunner, RunOutcome, RunSpec};
use super::BotKind;

pub const RED_CI_GRACE_HOURS: i64 = 2;
pub const STALE_DEPLOY_DAYS: i64 = 14;
const NO_WORKFLOW_TIMEOUT_HOURS: i64 = 4;

#[derive(Deserialize)]
struct CommitRunsResponse {
    workflow_runs: Vec<CommitWorkflowRun>,
}

#[derive(Deserialize)]
struct CommitWorkflowRun {
    status: String,
    conclusion: Option<String>,
    html_url: String,
}

fn service_id() -> Uuid {
    let host = std::env::var("HOSTNAME").unwrap_or_default();
    Uuid::new_v5(
        &Uuid::NAMESPACE_OID,
        format!("sulion-maint-github:{host}").as_bytes(),
    )
}

async fn github_token() -> Option<String> {
    secret_pty::redeem_for_service(service_id(), "gh")
        .await
        .map(|env| env.and_then(|mut map| map.remove("GH_TOKEN")))
        .unwrap_or_else(|err| {
            tracing::warn!(%err, "redeem GitHub token for maintenance bot failed");
            None
        })
}

fn github_client() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(concat!("sulion-maint/", env!("CARGO_PKG_VERSION")))
        .timeout(StdDuration::from_secs(20))
        .build()
        .expect("build maintenance GitHub HTTP client")
}

#[derive(sqlx::FromRow)]
struct PendingPushRow {
    id: Uuid,
    bot_kind: String,
    repo_name: String,
    pushed_sha: String,
    cognition_session_uuid: Option<Uuid>,
    finished_at: chrono::DateTime<Utc>,
    origin_url: Option<String>,
}

/// Checks GitHub Actions outcomes for maintenance bot pushes whose CI is still
/// pending. Trips the repo circuit breaker and files an `action_required`
/// notification on regression, and promotes or pauses Brain canary rollouts.
pub async fn reconcile_pending_push_outcomes(pool: &Pool) -> anyhow::Result<usize> {
    let pending: Vec<PendingPushRow> = sqlx::query_as(
        "SELECT m.id, m.bot_kind, m.repo_name, m.pushed_sha,
                m.cognition_session_uuid, m.finished_at, r.origin_url
           FROM maintenance_runs m
           LEFT JOIN repo_runtime_state r ON r.repo_name = m.repo_name
          WHERE m.status = 'pushed'
            AND m.actions_outcome = 'pending'
            AND m.pushed_sha IS NOT NULL
          ORDER BY m.finished_at ASC
          LIMIT 10",
    )
    .fetch_all(pool)
    .await?;

    if pending.is_empty() {
        return Ok(0);
    }

    let Some(token) = github_token().await else {
        return Ok(0);
    };
    let client = github_client();
    let mut updated = 0usize;

    for row in pending {
        let Some((owner, name)) = row.origin_url.as_deref().and_then(repo_ci::github_repo) else {
            mark_push_outcome(pool, row.id, "succeeded", None).await?;
            updated += 1;
            continue;
        };
        let url = format!(
            "{GITHUB_API_BASE}/repos/{owner}/{name}/actions/runs?head_sha={}&per_page=20",
            row.pushed_sha
        );
        let resp = client
            .get(&url)
            .bearer_auth(&token)
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28")
            .send()
            .await;
        let Ok(resp) = resp else {
            continue;
        };
        if !resp.status().is_success() {
            continue;
        }
        let Ok(body) = resp.json::<CommitRunsResponse>().await else {
            continue;
        };

        if body.workflow_runs.is_empty() {
            if Utc::now() - row.finished_at >= Duration::hours(NO_WORKFLOW_TIMEOUT_HOURS) {
                mark_push_outcome(pool, row.id, "succeeded", None).await?;
                reconcile_canary_for_run(pool, row.id, true, None).await?;
                updated += 1;
            }
            continue;
        }

        if body.workflow_runs.iter().any(|r| r.status != "completed") {
            continue;
        }

        let failed_run = body.workflow_runs.iter().find(|r| {
            !matches!(
                r.conclusion.as_deref(),
                Some("success" | "neutral" | "skipped")
            )
        });

        if let Some(failed) = failed_run {
            mark_push_outcome(pool, row.id, "failed", Some(&failed.html_url)).await?;
            reconcile_canary_for_run(pool, row.id, false, Some(&failed.html_url)).await?;
            let _ = notifications::create_or_update(
                pool,
                CreateNotification {
                    kind: "ci_regression".to_owned(),
                    severity: NotificationSeverity::ActionRequired,
                    repo_name: Some(row.repo_name.clone()),
                    workspace_id: None,
                    session_uuid: row.cognition_session_uuid,
                    run_url: Some(failed.html_url.clone()),
                    brain_memory_id: None,
                    title: format!(
                        "Maintenance bot push turned CI red on {} ({})",
                        row.repo_name, row.bot_kind
                    ),
                    summary: format!(
                        "Commit {} pushed by `{}` failed GitHub Actions. Circuit breaker is now open for 24h.",
                        &row.pushed_sha[..row.pushed_sha.len().min(10)],
                        row.bot_kind
                    ),
                    details_json: json!({
                        "run_id": row.id,
                        "bot_kind": BotKind::CiHeal.as_str(),
                        "source_bot_kind": row.bot_kind,
                        "pushed_sha": row.pushed_sha,
                        "actions_run_url": failed.html_url,
                    }),
                    dedupe_key: Some(format!("maint:regression:{}:{}", row.repo_name, row.pushed_sha)),
                },
            )
            .await;
            updated += 1;
        } else {
            let run_url = body.workflow_runs.first().map(|r| r.html_url.as_str());
            mark_push_outcome(pool, row.id, "succeeded", run_url).await?;
            reconcile_canary_for_run(pool, row.id, true, run_url).await?;
            let _ = sqlx::query(
                "UPDATE notifications
                    SET state = 'resolved',
                        updated_at = NOW(),
                        resolved_at = NOW()
                  WHERE repo_name = $1
                    AND kind IN ('ci_regression', 'maintenance_ci_regression')
                    AND state IN ('open', 'acknowledged')",
            )
            .bind(&row.repo_name)
            .execute(pool)
            .await;
            updated += 1;
        }
    }

    Ok(updated)
}

async fn mark_push_outcome(
    pool: &Pool,
    run_id: Uuid,
    outcome: &str,
    run_url: Option<&str>,
) -> anyhow::Result<()> {
    sqlx::query(
        "UPDATE maintenance_runs
            SET actions_outcome = $2,
                actions_run_url = COALESCE($3, actions_run_url)
          WHERE id = $1",
    )
    .bind(run_id)
    .bind(outcome)
    .bind(run_url)
    .execute(pool)
    .await?;
    Ok(())
}

/// Promotes a canary rollout to `active` once its canary push passes CI, or
/// pauses the rollout and notifies the operator if the canary fails CI.
async fn reconcile_canary_for_run(
    pool: &Pool,
    run_id: Uuid,
    succeeded: bool,
    run_url: Option<&str>,
) -> anyhow::Result<()> {
    let rollout: Option<(Uuid, String, Option<String>, Option<Uuid>)> = sqlx::query_as(
        "SELECT id, title, canary_repo, brain_memory_id
           FROM maintenance_rollouts
          WHERE canary_run_id = $1 AND status = 'canary'",
    )
    .bind(run_id)
    .fetch_optional(pool)
    .await?;
    let Some((rollout_id, title, canary_repo, brain_memory_id)) = rollout else {
        return Ok(());
    };
    if succeeded {
        sqlx::query(
            "UPDATE maintenance_rollouts
                SET status = 'active',
                    canary_verified_at = NOW(),
                    updated_at = NOW()
              WHERE id = $1",
        )
        .bind(rollout_id)
        .execute(pool)
        .await?;
        tracing::info!(%rollout_id, %title, ?canary_repo, "canary CI green; promoted ecosystem rollout to active");
    } else {
        sqlx::query(
            "UPDATE maintenance_rollouts
                SET status = 'paused',
                    pause_reason = 'canary CI failed on main',
                    updated_at = NOW()
              WHERE id = $1",
        )
        .bind(rollout_id)
        .execute(pool)
        .await?;
        sqlx::query(
            "UPDATE maintenance_rollout_targets
                SET status = 'failed',
                    note = 'canary CI failed on main',
                    updated_at = NOW()
              WHERE rollout_id = $1 AND run_id = $2",
        )
        .bind(rollout_id)
        .bind(run_id)
        .execute(pool)
        .await?;
        let _ = notifications::create_or_update(
            pool,
            CreateNotification {
                kind: "ecosystem_canary_failed".to_owned(),
                severity: NotificationSeverity::ActionRequired,
                repo_name: canary_repo.clone(),
                workspace_id: None,
                session_uuid: None,
                run_url: run_url.map(str::to_owned),
                brain_memory_id,
                title: format!("Ecosystem rollout canary failed: {title}"),
                summary: format!(
                    "Canary repo `{}` failed CI after porting `{title}`. Rollout has been paused before fanning out to other repositories.",
                    canary_repo.as_deref().unwrap_or("unknown")
                ),
                details_json: json!({ "rollout_id": rollout_id, "canary_run_id": run_id }),
                dedupe_key: Some(format!("maint:canary:{rollout_id}")),
            },
        )
        .await;
    }
    Ok(())
}

/// Finds the oldest eligible repository whose `main` branch CI has been red for
/// at least `RED_CI_GRACE_HOURS` (2 hours) and attempts an automated fix.
pub async fn run_next_red_ci_heal(
    runner: &MaintenanceRunner,
) -> anyhow::Result<Option<RunOutcome>> {
    let cutoff = Utc::now() - Duration::hours(RED_CI_GRACE_HOURS);
    let eligibilities = list_repo_eligibility(runner.pool()).await?;

    let mut candidate: Option<(String, String, chrono::DateTime<Utc>)> = None;
    for repo in eligibilities {
        if !repo.eligible || repo.has_live_pty || repo.breaker_tripped {
            continue;
        }
        if repo.ci_state.as_deref() != Some("failed") || repo.ci_branch.as_deref() != Some("main") {
            continue;
        }
        let Some(failed_at) = repo.ci_run_updated_at else {
            continue;
        };
        if failed_at > cutoff {
            continue;
        }
        if repo.head_committed_at.is_some_and(|at| at > cutoff) {
            continue;
        }
        let run_url: Option<String> =
            sqlx::query_scalar("SELECT ci_run_url FROM repo_runtime_state WHERE repo_name = $1")
                .bind(&repo.repo_name)
                .fetch_optional(runner.pool())
                .await?
                .flatten();
        let Some(run_url) = run_url else {
            continue;
        };
        let trigger_key = format!("ci:{}:{run_url}", repo.repo_name);
        let already_tried: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM maintenance_runs WHERE trigger_key = $1)",
        )
        .bind(&trigger_key)
        .fetch_one(runner.pool())
        .await?;
        if already_tried {
            continue;
        }
        let older = candidate
            .as_ref()
            .is_none_or(|(_, _, prev_at)| failed_at < *prev_at);
        if older {
            candidate = Some((repo.repo_name, run_url, failed_at));
        }
    }

    let Some((repo_name, run_url, failed_at)) = candidate else {
        return Ok(None);
    };
    let run_id_hint = extract_actions_run_id(&run_url);
    let brief = build_ci_heal_brief(&repo_name, &run_url, run_id_hint.as_deref());
    runner
        .execute(RunSpec {
            bot_kind: BotKind::CiHeal,
            repo_name: repo_name.clone(),
            trigger_reason: format!(
                "main CI red since {} ({run_url})",
                failed_at.format("%Y-%m-%dT%H:%MZ")
            ),
            trigger_key: format!("ci:{repo_name}:{run_url}"),
            brief,
            dedupe_key: format!("maint:ci:{repo_name}"),
            run_url: Some(run_url),
            brain_memory_id: None,
        })
        .await
}

/// Executes an explicit operator-triggered CI-heal retry on `repo_name`,
/// bypassing the 2-hour grace delay while keeping human-PTY and push-gate
/// safety checks intact.
pub async fn run_ci_heal_for_repo(
    runner: &MaintenanceRunner,
    repo_name: &str,
    requested_run_url: Option<&str>,
) -> anyhow::Result<Option<RunOutcome>> {
    let db_run_url: Option<String> =
        sqlx::query_scalar("SELECT ci_run_url FROM repo_runtime_state WHERE repo_name = $1")
            .bind(repo_name)
            .fetch_optional(runner.pool())
            .await?
            .flatten();
    let run_url = db_run_url
        .or_else(|| requested_run_url.map(str::to_owned))
        .unwrap_or_else(|| format!("https://github.com/chris-arsenault/{repo_name}/actions"));
    let run_id_hint = extract_actions_run_id(&run_url);
    let brief = build_ci_heal_brief(repo_name, &run_url, run_id_hint.as_deref());
    runner
        .execute(RunSpec {
            bot_kind: BotKind::CiHeal,
            repo_name: repo_name.to_owned(),
            trigger_reason: format!("operator-requested CI heal retry ({run_url})"),
            trigger_key: format!("ci:{repo_name}:{run_url}"),
            brief,
            dedupe_key: format!("maint:ci:{repo_name}"),
            run_url: Some(run_url),
            brain_memory_id: None,
        })
        .await
}

fn extract_actions_run_id(run_url: &str) -> Option<String> {
    let tail = run_url.rsplit("/actions/runs/").next()?;
    let digits: String = tail.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        None
    } else {
        Some(digits)
    }
}

fn build_ci_heal_brief(repo_name: &str, run_url: &str, run_id: Option<&str>) -> String {
    let log_cmd = match run_id {
        Some(id) => format!("with-cred -- gh run view {id} --log-failed"),
        None => "with-cred -- gh run list --branch main --limit 5".to_owned(),
    };
    format!(
        "Main branch CI has been red for >= {RED_CI_GRACE_HOURS} hours on repository `{repo_name}`.\n\
         Failing run URL: {run_url}\n\n\
         Workflow:\n\
         1. Call sulion brain recall --tenant personal for `{repo_name}` first.\n\
         2. Inspect the ACTUAL failure logs by running `{log_cmd}`. Never guess at a failure \
            cause if logs are unavailable.\n\
         3. Classify the failure:\n\
            - If logs are unavailable, or the failure is an expired secret/credential, AWS/TrueNAS \
              outage, or requires destructive Terraform/IAM/database migration changes: DO NOT hack \
              around it. Call sulion maintenance request-attention (kind: `ci_heal_blocked`) with \
              the exact error and exit cleanly.\n\
            - If it is a real code, test, lint, dependency, Dockerfile, or non-privileged workflow \
              bug: reproduce it locally in this worktree, apply the minimal root-cause fix, and \
              NEVER weaken tests, lints, auth, or IAM guardrails.\n\
         4. Commit your fix cleanly (`fix(ci): ...`), run the repo's local CI/test commands against \
            the committed HEAD, call `sulion maintenance report-validation` with the 40-char \
            `git rev-parse HEAD` SHA and `passed: true`, and push with `sulion maintenance push`.\n\
         5. Watch the remote GitHub Actions CI run for your pushed commit (`with-cred -- gh run \
            list --commit <sha> --limit 5` and `with-cred -- gh run watch <id> --exit-status`). \
            If CI fails, inspect `with-cred -- gh run view <id> --log-failed`, fix the failure in \
            this worktree, commit, validate, and run `sulion maintenance push` again (up to 3 \
            pushes total). Once CI is green, call `sulion maintenance record-summary` and exit; if \
            blocked or still red after 3 pushes, call `sulion maintenance request-attention`."
    )
}

/// Identifies a safe, `workflow_dispatch`-enabled deployment workflow file in
/// `.github/workflows/`. Rejects workflows that mention `terraform destroy` or
/// lack a recognizable deployment step.
pub fn find_safe_dispatchable_deploy_workflow(repo_path: &Path) -> Option<String> {
    let dir = repo_path.join(".github/workflows");
    let entries = std::fs::read_dir(&dir).ok()?;
    let mut files: Vec<String> = entries
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.ends_with(".yml") || name.ends_with(".yaml") {
                Some(name)
            } else {
                None
            }
        })
        .collect();
    files.sort();

    for name in files {
        let Ok(content) = std::fs::read_to_string(dir.join(&name)) else {
            continue;
        };
        if is_safe_dispatchable_deploy_workflow(&content) {
            return Some(name);
        }
    }
    None
}

pub fn is_safe_dispatchable_deploy_workflow(yaml: &str) -> bool {
    let lower = yaml.to_ascii_lowercase();
    if !lower.contains("workflow_dispatch") {
        return false;
    }
    if lower.contains("terraform destroy") || lower.contains("force_destroy") {
        return false;
    }
    lower.contains("deploy-truenas")
        || lower.contains("deploy to truenas")
        || lower.contains("deploy to komodo")
        || lower.contains("terraform deploy")
}

/// Exercises one stale deployment (last successful `dora_deployments` run >= 14
/// days ago) by dispatching its safe `workflow_dispatch` deploy workflow on `main`.
pub async fn exercise_next_stale_deploy(
    pool: &Pool,
    repos_root: &Path,
) -> anyhow::Result<Option<String>> {
    let stale_cutoff = Utc::now() - Duration::days(STALE_DEPLOY_DAYS);
    let eligibilities = list_repo_eligibility(pool).await?;

    let mut chosen: Option<(String, String, String, chrono::DateTime<Utc>)> = None;
    for repo in eligibilities {
        if !repo.eligible || repo.has_live_pty || repo.breaker_tripped {
            continue;
        }
        // Only exercise repos that aren't already red or currently running CI.
        if matches!(repo.ci_state.as_deref(), Some("failed" | "in_progress")) {
            continue;
        }
        let Some(last_deploy) = repo.last_deployed_at else {
            continue;
        };
        if last_deploy > stale_cutoff {
            continue;
        }
        let Some(slug) = repo.github_slug else {
            continue;
        };
        let recent_dispatch: bool = sqlx::query_scalar(
            "SELECT EXISTS(
                 SELECT 1 FROM maintenance_runs
                  WHERE repo_name = $1
                    AND bot_kind = 'stale_deploy'
                    AND started_at >= NOW() - make_interval(days => $2)
             )",
        )
        .bind(&repo.repo_name)
        .bind(STALE_DEPLOY_DAYS as i32)
        .fetch_one(pool)
        .await?;
        if recent_dispatch {
            continue;
        }
        let repo_path = repos_root.join(&repo.repo_name);
        let Some(workflow_file) = find_safe_dispatchable_deploy_workflow(&repo_path) else {
            continue;
        };
        let older = chosen
            .as_ref()
            .is_none_or(|(_, _, _, prev)| last_deploy < *prev);
        if older {
            chosen = Some((repo.repo_name, slug, workflow_file, last_deploy));
        }
    }

    let Some((repo_name, slug, workflow_file, last_deploy)) = chosen else {
        return Ok(None);
    };
    let Some(token) = github_token().await else {
        tracing::warn!(%repo_name, "skipping stale deploy exercise: no broker GH_TOKEN");
        return Ok(None);
    };

    let url =
        format!("{GITHUB_API_BASE}/repos/{slug}/actions/workflows/{workflow_file}/dispatches");
    let resp = github_client()
        .post(&url)
        .bearer_auth(&token)
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .json(&json!({ "ref": "main" }))
        .send()
        .await
        .with_context(|| {
            format!("dispatch stale deploy workflow {workflow_file} for {repo_name}")
        })?;
    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        bail!(
            "GitHub workflow_dispatch failed for {repo_name}/{workflow_file} ({status}): {}",
            body.chars().take(200).collect::<String>()
        );
    }

    let run_id = Uuid::new_v4();
    let today = Utc::now().format("%Y-%m-%d");
    sqlx::query(
        "INSERT INTO maintenance_runs (
             id, bot_kind, repo_name, trigger_reason, trigger_key,
             status, summary, details_json, finished_at
         )
         VALUES ($1, 'stale_deploy', $2, $3, $4, 'dispatched', $5, $6, NOW())",
    )
    .bind(run_id)
    .bind(&repo_name)
    .bind(format!(
        "last deployment {} was >= {STALE_DEPLOY_DAYS}d ago",
        last_deploy.format("%Y-%m-%d")
    ))
    .bind(format!("stale_deploy:{repo_name}:{today}"))
    .bind(format!(
        "Dispatched {workflow_file} on main to exercise stale deployment"
    ))
    .bind(json!({ "workflow_file": workflow_file, "last_deployed_at": last_deploy }))
    .execute(pool)
    .await?;

    tracing::info!(%repo_name, %workflow_file, "dispatched stale deployment exercise");
    Ok(Some(repo_name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_actions_run_id_from_url() {
        assert_eq!(
            extract_actions_run_id(
                "https://github.com/chris-arsenault/sulion/actions/runs/123456789"
            ),
            Some("123456789".to_owned())
        );
        assert_eq!(
            extract_actions_run_id(
                "https://github.com/chris-arsenault/sulion/actions/runs/987/attempts/2"
            ),
            Some("987".to_owned())
        );
    }

    #[test]
    fn workflow_safety_filter_accepts_truenas_dispatch_and_rejects_destroy() {
        let good = "name: Deploy\non:\n  push:\n  workflow_dispatch:\njobs:\n  deploy:\n    steps:\n      - name: Deploy to TrueNAS\n";
        assert!(is_safe_dispatchable_deploy_workflow(good));

        let no_dispatch = "name: Deploy\non:\n  push:\njobs:\n  deploy:\n    steps:\n      - name: Deploy to TrueNAS\n";
        assert!(!is_safe_dispatchable_deploy_workflow(no_dispatch));

        let destroy = "name: Teardown\non:\n  workflow_dispatch:\njobs:\n  d:\n    steps:\n      - name: Terraform deploy\n      - run: terraform destroy -auto-approve\n";
        assert!(!is_safe_dispatchable_deploy_workflow(destroy));
    }
}
