//! Repository eligibility, active-human locks, circuit breakers, and daily
//! push budgets for autonomous maintenance bots.
//!
//! Managed scope (user requirement):
//! - GitHub origin owned by `chris-arsenault` only (excludes `excellaco/*`,
//!   `scuba-sense-inc/*`, third-party orgs, and local-only checkouts).
//! - Active or deployed: either has recorded `dora_deployments` history or
//!   committed within the last `ACTIVE_COMMIT_WINDOW_DAYS` (90 days).
//! - Not muted in `maintenance_repo_settings`.

use std::collections::HashSet;

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

use crate::db::Pool;
use crate::repo_ci;

pub const ALLOWED_GITHUB_OWNER: &str = "chris-arsenault";
pub const ACTIVE_COMMIT_WINDOW_DAYS: i64 = 90;
pub const DAILY_PUSH_CAP: i64 = 8;
pub const MAX_CONSECUTIVE_FAILURES_24H: i64 = 2;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepoEligibilityView {
    pub repo_name: String,
    pub path: String,
    pub github_slug: Option<String>,
    pub eligible: bool,
    pub reason: String,
    pub muted: bool,
    pub mute_reason: Option<String>,
    pub has_live_pty: bool,
    pub breaker_tripped: bool,
    pub ci_state: Option<String>,
    pub ci_branch: Option<String>,
    pub ci_run_updated_at: Option<DateTime<Utc>>,
    pub last_deployed_at: Option<DateTime<Utc>>,
    pub head_committed_at: Option<DateTime<Utc>>,
}

#[derive(sqlx::FromRow)]
struct RepoCandidateRow {
    repo_name: String,
    path: String,
    origin_url: Option<String>,
    head_committed_at: Option<DateTime<Utc>>,
    ci_state: Option<String>,
    ci_branch: Option<String>,
    ci_run_updated_at: Option<DateTime<Utc>>,
    muted: bool,
    mute_reason: Option<String>,
    last_deployed_at: Option<DateTime<Utc>>,
}

/// Evaluates eligibility for every discovered repository on the node.
pub async fn list_repo_eligibility(pool: &Pool) -> anyhow::Result<Vec<RepoEligibilityView>> {
    let rows: Vec<RepoCandidateRow> = sqlx::query_as(
        "SELECT r.repo_name,
                r.path,
                r.origin_url,
                r.head_committed_at,
                r.ci_state,
                r.ci_branch,
                r.ci_run_updated_at,
                COALESCE(s.muted, FALSE) AS muted,
                s.mute_reason,
                (SELECT MAX(d.deployed_at)
                   FROM dora_deployments d
                  WHERE d.repo_name = r.repo_name) AS last_deployed_at
           FROM repo_runtime_state r
           LEFT JOIN maintenance_repo_settings s ON s.repo_name = r.repo_name
          WHERE r.exists = TRUE
          ORDER BY r.repo_name",
    )
    .fetch_all(pool)
    .await?;

    let live_repos: HashSet<String> =
        sqlx::query_scalar("SELECT DISTINCT repo FROM pty_sessions WHERE state = 'live' AND owner_visible(id,'personal')")
            .fetch_all(pool)
            .await?
            .into_iter()
            .collect();

    let tripped_repos = tripped_breaker_repos(pool).await?;
    let now = Utc::now();

    Ok(rows
        .into_iter()
        .map(|row| {
            let has_live_pty = live_repos.contains(&row.repo_name);
            let breaker_tripped = tripped_repos.contains(&row.repo_name);
            let (github_slug, eligible, reason) = evaluate_candidate(
                row.origin_url.as_deref(),
                row.head_committed_at,
                row.last_deployed_at,
                row.muted,
                row.mute_reason.as_deref(),
                now,
            );
            RepoEligibilityView {
                repo_name: row.repo_name,
                path: row.path,
                github_slug,
                eligible,
                reason,
                muted: row.muted,
                mute_reason: row.mute_reason,
                has_live_pty,
                breaker_tripped,
                ci_state: row.ci_state,
                ci_branch: row.ci_branch,
                ci_run_updated_at: row.ci_run_updated_at,
                last_deployed_at: row.last_deployed_at,
                head_committed_at: row.head_committed_at,
            }
        })
        .collect())
}

pub fn evaluate_candidate(
    origin_url: Option<&str>,
    head_committed_at: Option<DateTime<Utc>>,
    last_deployed_at: Option<DateTime<Utc>>,
    muted: bool,
    mute_reason: Option<&str>,
    now: DateTime<Utc>,
) -> (Option<String>, bool, String) {
    let Some(origin) = origin_url else {
        return (None, false, "local-only repository (no origin)".to_owned());
    };
    let Some((owner, name)) = repo_ci::github_repo(origin) else {
        return (None, false, "non-GitHub origin".to_owned());
    };
    let slug = format!("{owner}/{name}");
    if !owner.eq_ignore_ascii_case(ALLOWED_GITHUB_OWNER) {
        return (
            Some(slug),
            false,
            format!("owner `{owner}` is outside `{ALLOWED_GITHUB_OWNER}`"),
        );
    }
    if muted {
        let note = mute_reason
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(|text| format!("muted: {text}"))
            .unwrap_or_else(|| "muted in Sulion".to_owned());
        return (Some(slug), false, note);
    }
    let cutoff = now - Duration::days(ACTIVE_COMMIT_WINDOW_DAYS);
    let recently_active = head_committed_at.is_some_and(|at| at >= cutoff);
    if last_deployed_at.is_some() {
        return (Some(slug), true, "deployed repository".to_owned());
    }
    if recently_active {
        return (Some(slug), true, "active within 90 days".to_owned());
    }
    (
        Some(slug),
        false,
        format!("dormant (no deploy history and no commits in {ACTIVE_COMMIT_WINDOW_DAYS}d)"),
    )
}

/// Repositories whose circuit breaker is currently open due to either a
/// post-push CI regression or repeated failed/blocked bot attempts in 24h.
pub async fn tripped_breaker_repos(pool: &Pool) -> anyhow::Result<HashSet<String>> {
    let rows: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT repo_name FROM (
             -- Any bot push whose post-push CI went red within the last 24h
             SELECT repo_name
               FROM maintenance_runs
              WHERE status = 'pushed'
                AND actions_outcome = 'failed'
                AND finished_at >= NOW() - INTERVAL '24 hours'
             UNION
             -- 2+ blocked or failed runs on the same repo + bot_kind in the last 24h
             SELECT repo_name
               FROM maintenance_runs
              WHERE status IN ('blocked', 'failed')
                AND started_at >= NOW() - INTERVAL '24 hours'
              GROUP BY repo_name, bot_kind
             HAVING COUNT(*) >= $1
         ) tripped",
    )
    .bind(MAX_CONSECUTIVE_FAILURES_24H)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().collect())
}

pub async fn is_repo_busy_with_human(pool: &Pool, repo_name: &str) -> anyhow::Result<bool> {
    let live: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM pty_sessions WHERE repo = $1 AND state = 'live' AND owner_visible(id,'personal'))",
    )
    .bind(repo_name)
    .fetch_one(pool)
    .await?;
    Ok(live)
}

pub async fn pushes_last_24h(pool: &Pool) -> anyhow::Result<i64> {
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM maintenance_runs
          WHERE status = 'pushed' AND finished_at >= NOW() - INTERVAL '24 hours'",
    )
    .fetch_one(pool)
    .await?;
    Ok(count)
}

pub async fn is_breaker_tripped_for(
    pool: &Pool,
    repo_name: &str,
    bot_kind: &str,
) -> anyhow::Result<Option<String>> {
    let regressed: bool = sqlx::query_scalar(
        "SELECT EXISTS(
             SELECT 1 FROM maintenance_runs
              WHERE repo_name = $1
                AND status = 'pushed'
                AND actions_outcome = 'failed'
                AND finished_at >= NOW() - INTERVAL '24 hours'
         )",
    )
    .bind(repo_name)
    .fetch_one(pool)
    .await?;
    if regressed {
        return Ok(Some(
            "previous bot push turned CI red within the last 24h".to_owned(),
        ));
    }

    let failures: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM maintenance_runs
          WHERE repo_name = $1
            AND bot_kind = $2
            AND status IN ('blocked', 'failed')
            AND started_at >= NOW() - INTERVAL '24 hours'",
    )
    .bind(repo_name)
    .bind(bot_kind)
    .fetch_one(pool)
    .await?;
    if failures >= MAX_CONSECUTIVE_FAILURES_24H {
        return Ok(Some(format!(
            "{failures} blocked/failed `{bot_kind}` runs in the last 24h"
        )));
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eligibility_enforces_owner_activity_and_mute() {
        let now = Utc::now();
        let recent = Some(now - Duration::days(10));
        let old = Some(now - Duration::days(120));

        // Allowed owner + recent commit
        let (slug, ok, _) = evaluate_candidate(
            Some("git@github.com:chris-arsenault/sulion.git"),
            recent,
            None,
            false,
            None,
            now,
        );
        assert_eq!(slug.as_deref(), Some("chris-arsenault/sulion"));
        assert!(ok);

        // Allowed owner + deployed even if older commit
        let (_, ok, _) = evaluate_candidate(
            Some("git@github.com:chris-arsenault/tastebase.git"),
            old,
            Some(now - Duration::days(30)),
            false,
            None,
            now,
        );
        assert!(ok);

        // Excluded employer org
        let (_, ok, reason) = evaluate_candidate(
            Some("git@github.com:excellaco/oig-cdo.git"),
            recent,
            None,
            false,
            None,
            now,
        );
        assert!(!ok);
        assert!(reason.contains("excellaco"));

        // Excluded dormant personal repo
        let (_, ok, reason) = evaluate_candidate(
            Some("git@github.com:chris-arsenault/old-experiment.git"),
            old,
            None,
            false,
            None,
            now,
        );
        assert!(!ok);
        assert!(reason.contains("dormant"));

        // Muted personal repo
        let (_, ok, reason) = evaluate_candidate(
            Some("git@github.com:chris-arsenault/ahara-infra.git"),
            recent,
            None,
            true,
            Some("infra freeze"),
            now,
        );
        assert!(!ok);
        assert!(reason.contains("infra freeze"));
    }
}
