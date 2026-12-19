//! Bot 1 — Autonomous package update bot.
//!
//! Discovers eligible active `chris-arsenault/*` repositories with Rust, Node,
//! Python, or GitHub Actions manifests on a staggered 7-day per-repo cadence
//! (at most 1 repo per scheduler tick, bounded by the global daily push cap).
//! Safe updates are verified and pushed via Sulion's mechanical push gate;
//! breaking major upgrades or test failures preserve the isolated worktree and
//! raise a Sulion notification.

use std::path::Path;

use chrono::{Duration, Utc};

use crate::db::Pool;

use super::eligibility::list_repo_eligibility;
use super::runner::{MaintenanceRunner, RunOutcome, RunSpec};
use super::BotKind;

pub const PACKAGE_COOLDOWN_DAYS: i64 = 7;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoEcosystems {
    pub rust_manifests: Vec<String>,
    pub node_manifests: Vec<String>,
    pub python_manifests: Vec<String>,
    pub has_workflows: bool,
    pub has_makefile: bool,
}

impl RepoEcosystems {
    pub fn has_any_packages(&self) -> bool {
        !self.rust_manifests.is_empty()
            || !self.node_manifests.is_empty()
            || !self.python_manifests.is_empty()
    }

    pub fn tags(&self) -> Vec<String> {
        let mut out = Vec::new();
        if !self.rust_manifests.is_empty() {
            out.push("rust".to_owned());
        }
        if !self.node_manifests.is_empty() {
            out.push("node".to_owned());
        }
        if !self.python_manifests.is_empty() {
            out.push("python".to_owned());
        }
        if self.has_workflows {
            out.push("github-actions".to_owned());
        }
        if self.has_makefile {
            out.push("makefile".to_owned());
        }
        out
    }
}

pub fn detect_ecosystems(repo_path: &Path) -> RepoEcosystems {
    let mut rust_manifests = Vec::new();
    for rel in ["Cargo.toml", "backend/Cargo.toml"] {
        if repo_path.join(rel).is_file() {
            rust_manifests.push(rel.to_owned());
        }
    }
    let mut node_manifests = Vec::new();
    for rel in ["package.json", "frontend/package.json", "web/package.json"] {
        if repo_path.join(rel).is_file() {
            node_manifests.push(rel.to_owned());
        }
    }
    let mut python_manifests = Vec::new();
    for rel in ["pyproject.toml", "requirements.txt"] {
        if repo_path.join(rel).is_file() {
            python_manifests.push(rel.to_owned());
        }
    }
    let workflows_dir = repo_path.join(".github/workflows");
    let has_workflows = workflows_dir.is_dir()
        && std::fs::read_dir(&workflows_dir)
            .ok()
            .is_some_and(|mut entries| entries.any(|e| e.is_ok()));
    let has_makefile = repo_path.join("Makefile").is_file();

    RepoEcosystems {
        rust_manifests,
        node_manifests,
        python_manifests,
        has_workflows,
        has_makefile,
    }
}

/// Picks the next eligible repository due for a package-update pass (longest
/// time since its last `package_updates` run, at least `PACKAGE_COOLDOWN_DAYS`
/// ago, not busy with a human PTY, and not breaker-tripped).
pub async fn select_next_due_repo(
    pool: &Pool,
    repos_root: &Path,
) -> anyhow::Result<Option<(String, RepoEcosystems)>> {
    let cutoff = Utc::now() - Duration::days(PACKAGE_COOLDOWN_DAYS);
    let eligibilities = list_repo_eligibility(pool).await?;

    let mut best: Option<(Option<chrono::DateTime<Utc>>, String, RepoEcosystems)> = None;
    for repo in eligibilities {
        if !repo.eligible || repo.has_live_pty || repo.breaker_tripped {
            continue;
        }
        let repo_path = repos_root.join(&repo.repo_name);
        let eco = detect_ecosystems(&repo_path);
        if !eco.has_any_packages() {
            continue;
        }
        let last_run: Option<chrono::DateTime<Utc>> = sqlx::query_scalar(
            "SELECT MAX(started_at) FROM maintenance_runs
              WHERE repo_name = $1 AND bot_kind = 'package_updates'",
        )
        .bind(&repo.repo_name)
        .fetch_one(pool)
        .await?;
        if last_run.is_some_and(|at| at > cutoff) {
            continue;
        }
        let better = match &best {
            None => true,
            Some((best_at, _, _)) => match (last_run, best_at) {
                (None, Some(_)) => true,
                (Some(a), Some(b)) => a < *b,
                _ => false,
            },
        };
        if better {
            best = Some((last_run, repo.repo_name, eco));
        }
    }
    Ok(best.map(|(_, name, eco)| (name, eco)))
}

pub fn build_package_update_brief(repo_name: &str, eco: &RepoEcosystems) -> String {
    let mut parts = vec![format!(
        "Perform a routine dependency & package update pass for repository `{repo_name}`."
    )];
    if !eco.rust_manifests.is_empty() {
        parts.push(format!(
            "- Rust manifests detected: {}. Check for safe compatible updates (`cargo update`) \
             and security advisories without breaking MSRV or workspace pins.",
            eco.rust_manifests.join(", ")
        ));
    }
    if !eco.node_manifests.is_empty() {
        parts.push(format!(
            "- Node manifests detected: {}. Check `pnpm outdated` / `pnpm audit` (or the repo's \
             declared package manager). Apply safe patch/minor updates and refresh the lockfile.",
            eco.node_manifests.join(", ")
        ));
    }
    if !eco.python_manifests.is_empty() {
        parts.push(format!(
            "- Python manifests detected: {}. Apply safe patch/minor updates if a lockfile or \
             dependency manager is configured.",
            eco.python_manifests.join(", ")
        ));
    }
    parts.push(
        "Workflow:\n\
         1. Call sulion brain recall --tenant personal first to check any pinned-version constraints \
            or repo exceptions.\n\
         2. Inspect Makefile / AGENTS.md / .github/workflows to see this repo's exact lint, \
            typecheck, and test commands.\n\
         3. Apply safe updates (patch/minor/lockfile/security) that you can verify cleanly. \
            If everything is already up to date, make no commits, call sulion maintenance record-summary, and exit.\n\
         4. If you spot a breaking major upgrade or security advisory requiring breaking code \
            changes you cannot safely auto-migrate, do NOT push broken changes: either commit \
            only the safe verified updates and note the remaining major upgrade, OR if the whole \
            update is blocked call sulion maintenance request-attention (kind: \
            `package_update_blocked`) with exact package names, old->new versions, and what broke.\n\
         5. For verified updates: commit cleanly (`chore(deps): ...`), run the repo's validation \
            commands against the committed HEAD, call `sulion maintenance report-validation` with \
            the 40-char `git rev-parse HEAD` SHA and `passed: true`, and push with `sulion \
            maintenance push`.\n\
         6. Watch the remote GitHub Actions CI run for your pushed commit (`with-cred -- gh run \
            list --commit <sha> --limit 5` and `with-cred -- gh run watch <id> --exit-status`). \
            If CI fails, inspect `with-cred -- gh run view <id> --log-failed`, fix the failure in \
            this worktree, commit, validate, and push again (up to 3 pushes total). Call `sulion \
            maintenance record-summary` once CI passes, or `sulion maintenance request-attention` \
            if blocked."
            .to_owned(),
    );
    parts.join("\n")
}

/// Runs one due package-update bot pass if an eligible repository is ready.
pub async fn run_next_due(runner: &MaintenanceRunner) -> anyhow::Result<Option<RunOutcome>> {
    let Some((repo_name, eco)) = select_next_due_repo(runner.pool(), runner.repos_root()).await?
    else {
        return Ok(None);
    };
    let brief = build_package_update_brief(&repo_name, &eco);
    let today = Utc::now().format("%Y-%m-%d");
    runner
        .execute(RunSpec {
            bot_kind: BotKind::PackageUpdates,
            repo_name: repo_name.clone(),
            trigger_reason: format!("scheduled package update check ({})", eco.tags().join(", ")),
            trigger_key: format!("pkg:{repo_name}:{today}"),
            brief,
            dedupe_key: format!("maint:pkg:{repo_name}"),
            run_url: None,
            brain_memory_id: None,
        })
        .await
}

/// Executes an explicit operator-triggered package-update retry on `repo_name`.
pub async fn run_for_repo(
    runner: &MaintenanceRunner,
    repo_name: &str,
) -> anyhow::Result<Option<RunOutcome>> {
    let eco = detect_ecosystems(&runner.repos_root().join(repo_name));
    if !eco.has_any_packages() {
        return Ok(None);
    }
    let brief = build_package_update_brief(repo_name, &eco);
    let now = Utc::now().format("%Y-%m-%dT%H:%M");
    runner
        .execute(RunSpec {
            bot_kind: BotKind::PackageUpdates,
            repo_name: repo_name.to_owned(),
            trigger_reason: format!(
                "operator-requested package update retry ({})",
                eco.tags().join(", ")
            ),
            trigger_key: format!("pkg:{repo_name}:retry:{now}"),
            brief,
            dedupe_key: format!("maint:pkg:{repo_name}"),
            run_url: None,
            brain_memory_id: None,
        })
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_rust_and_node_manifests() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("backend")).unwrap();
        std::fs::create_dir_all(dir.path().join("frontend")).unwrap();
        std::fs::create_dir_all(dir.path().join(".github/workflows")).unwrap();
        std::fs::write(dir.path().join("backend/Cargo.toml"), "[package]\n").unwrap();
        std::fs::write(dir.path().join("frontend/package.json"), "{}\n").unwrap();
        std::fs::write(dir.path().join(".github/workflows/ci.yml"), "name: CI\n").unwrap();
        std::fs::write(dir.path().join("Makefile"), "ci:\n\t@true\n").unwrap();

        let eco = detect_ecosystems(dir.path());
        assert!(eco.has_any_packages());
        assert_eq!(eco.rust_manifests, vec!["backend/Cargo.toml"]);
        assert_eq!(eco.node_manifests, vec!["frontend/package.json"]);
        assert!(eco.has_workflows);
        assert!(eco.has_makefile);
        assert_eq!(
            eco.tags(),
            vec!["rust", "node", "github-actions", "makefile"]
        );
    }
}
