//! Bot 3 — Brain-driven cross-repo ecosystem propagation with 1-repo green-CI
//! canary gate and 2-3 repos/night gradual rollout.

use std::path::Path;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::db::Pool;

use super::eligibility::list_repo_eligibility;
use super::packages::detect_ecosystems;
use super::runner::{MaintenanceRunner, RunOutcome, RunSpec};
use super::BotKind;

/// Gradual rollout cap after canary CI passes green (user boundary: 2-3/night).
pub const MAX_ROLLOUT_TARGETS_PER_24H: i64 = 3;

const KNOWN_STACK_TAGS: &[&str] = &[
    "rust",
    "clippy",
    "cargo",
    "node",
    "pnpm",
    "typescript",
    "python",
    "terraform",
    "github-actions",
    "makefile",
];

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ProposeRolloutInput {
    pub brain_memory_id: Uuid,
    pub source_repo: String,
    pub source_commit: Option<String>,
    pub title: String,
    pub summary: String,
    pub instructions: String,
    #[serde(default)]
    pub applicability_tags: Vec<String>,
}

/// Creates a new canary-gated ecosystem rollout grounded in a Brain memory.
/// Deduplicates on `brain_memory_id` while an active/canary/paused rollout
/// already exists for that memory.
pub async fn propose_rollout(pool: &Pool, input: ProposeRolloutInput) -> anyhow::Result<Uuid> {
    let title = input.title.trim();
    let summary = input.summary.trim();
    let instructions = input.instructions.trim();
    let source_repo = input.source_repo.trim();
    anyhow::ensure!(!title.is_empty(), "rollout title is required");
    anyhow::ensure!(!summary.is_empty(), "rollout summary is required");
    anyhow::ensure!(
        !instructions.is_empty(),
        "rollout instructions are required"
    );
    anyhow::ensure!(!source_repo.is_empty(), "source_repo is required");

    let existing: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM maintenance_rollouts
          WHERE brain_memory_id = $1 AND status IN ('canary', 'active', 'paused')
          LIMIT 1",
    )
    .bind(input.brain_memory_id)
    .fetch_optional(pool)
    .await?;
    if let Some(id) = existing {
        return Ok(id);
    }

    let tags: Vec<String> = input
        .applicability_tags
        .into_iter()
        .map(|t| t.trim().to_ascii_lowercase())
        .filter(|t| !t.is_empty())
        .collect();
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO maintenance_rollouts (
             id, brain_memory_id, source_repo, source_commit,
             title, summary, instructions, applicability_tags, status
         )
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'canary')",
    )
    .bind(id)
    .bind(input.brain_memory_id)
    .bind(source_repo)
    .bind(
        input
            .source_commit
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
    )
    .bind(title)
    .bind(summary)
    .bind(instructions)
    .bind(&tags)
    .execute(pool)
    .await?;
    Ok(id)
}

/// Checks whether a local repository directory satisfies all recognized stack
/// tags on a rollout (e.g. `["rust", "clippy"]` requires both a Cargo manifest
/// and a `clippy.toml` file).
pub fn repo_matches_tags(repo_path: &Path, tags: &[String]) -> bool {
    let eco = detect_ecosystems(repo_path);
    let mut detected = eco.tags();
    if !eco.rust_manifests.is_empty() {
        detected.push("cargo".to_owned());
    }
    if repo_path.join("clippy.toml").is_file() || repo_path.join("backend/clippy.toml").is_file() {
        detected.push("clippy".to_owned());
    }
    if repo_path.join("pnpm-lock.yaml").is_file()
        || repo_path.join("frontend/pnpm-lock.yaml").is_file()
    {
        detected.push("pnpm".to_owned());
    }
    if repo_path.join("tsconfig.json").is_file()
        || repo_path.join("frontend/tsconfig.json").is_file()
    {
        detected.push("typescript".to_owned());
    }
    if repo_path.join("terraform").is_dir()
        || repo_path.join("infrastructure/terraform").is_dir()
        || repo_path.join("infra").is_dir()
    {
        detected.push("terraform".to_owned());
    }

    let required_stack_tags: Vec<&str> = tags
        .iter()
        .map(String::as_str)
        .filter(|tag| KNOWN_STACK_TAGS.contains(tag))
        .collect();
    if required_stack_tags.is_empty() {
        return false;
    }
    required_stack_tags
        .iter()
        .all(|req| detected.iter().any(|have| have == req))
}

#[derive(sqlx::FromRow)]
struct ActiveRolloutRow {
    id: Uuid,
    brain_memory_id: Option<Uuid>,
    source_repo: String,
    source_commit: Option<String>,
    title: String,
    summary: String,
    instructions: String,
    applicability_tags: Vec<String>,
    status: String,
    canary_run_id: Option<Uuid>,
}

/// Advances the highest-priority canary or active ecosystem rollout by at most
/// one target repository, enforcing the 1-repo green-CI canary gate and the
/// 3-target/24h gradual rollout cap.
pub async fn run_next_step(runner: &MaintenanceRunner) -> anyhow::Result<Option<RunOutcome>> {
    let rollouts: Vec<ActiveRolloutRow> = sqlx::query_as(
        "SELECT id, brain_memory_id, source_repo, source_commit,
                title, summary, instructions, applicability_tags,
                status, canary_run_id
           FROM maintenance_rollouts
          WHERE status IN ('canary', 'active')
          ORDER BY CASE status WHEN 'canary' THEN 0 ELSE 1 END, created_at ASC",
    )
    .fetch_all(runner.pool())
    .await?;

    if rollouts.is_empty() {
        return Ok(None);
    }

    let eligibilities = list_repo_eligibility(runner.pool()).await?;

    for rollout in rollouts {
        sync_rollout_targets(runner, &rollout, &eligibilities).await?;

        // If waiting on an already-pushed canary's CI result, hold this rollout.
        if rollout.status == "canary" && rollout.canary_run_id.is_some() {
            continue;
        }
        if rollout.status == "active" && rollout_cap_reached(runner.pool(), rollout.id).await? {
            continue;
        }

        let is_canary = rollout.status == "canary";
        let Some(target_repo) =
            pick_next_target(runner, rollout.id, is_canary, &eligibilities).await?
        else {
            continue;
        };

        sqlx::query(
            "UPDATE maintenance_rollout_targets
                SET status = 'in_progress',
                    is_canary = $3,
                    updated_at = NOW()
              WHERE rollout_id = $1 AND repo_name = $2",
        )
        .bind(rollout.id)
        .bind(&target_repo)
        .bind(is_canary)
        .execute(runner.pool())
        .await?;

        let brief = build_port_brief(&rollout, &target_repo, is_canary);
        let outcome = runner
            .execute(RunSpec {
                bot_kind: BotKind::EcosystemPort,
                repo_name: target_repo.clone(),
                trigger_reason: format!(
                    "{} ecosystem rollout `{}` from `{}`",
                    if is_canary { "canary" } else { "active" },
                    rollout.title,
                    rollout.source_repo
                ),
                trigger_key: format!("rollout:{}:{target_repo}", rollout.id),
                brief,
                dedupe_key: format!("maint:rollout:{}:{target_repo}", rollout.id),
                run_url: None,
                brain_memory_id: rollout.brain_memory_id,
            })
            .await?;

        let Some(outcome) = outcome else {
            sqlx::query(
                "UPDATE maintenance_rollout_targets
                    SET status = 'pending', updated_at = NOW()
                  WHERE rollout_id = $1 AND repo_name = $2",
            )
            .bind(rollout.id)
            .bind(&target_repo)
            .execute(runner.pool())
            .await?;
            return Ok(None);
        };

        apply_target_outcome(runner.pool(), rollout.id, &target_repo, is_canary, &outcome).await?;
        return Ok(Some(outcome));
    }

    Ok(None)
}

/// Resets a blocked/failed ecosystem rollout target for `repo_name` back to
/// `pending` (unpausing the rollout if paused) and executes the next step.
pub async fn retry_for_repo(
    runner: &MaintenanceRunner,
    repo_name: &str,
    prior_run_id: Option<Uuid>,
) -> anyhow::Result<Option<RunOutcome>> {
    let rollout_id: Option<Uuid> = sqlx::query_scalar(
        "SELECT rollout_id
           FROM maintenance_rollout_targets
          WHERE repo_name = $1
            AND (run_id = $2 OR status IN ('blocked', 'failed'))
          ORDER BY updated_at DESC
          LIMIT 1",
    )
    .bind(repo_name)
    .bind(prior_run_id)
    .fetch_optional(runner.pool())
    .await?;

    if let Some(rollout_id) = rollout_id {
        sqlx::query(
            "UPDATE maintenance_rollout_targets
                SET status = 'pending', note = NULL, updated_at = NOW()
              WHERE rollout_id = $1 AND repo_name = $2",
        )
        .bind(rollout_id)
        .bind(repo_name)
        .execute(runner.pool())
        .await?;
        sqlx::query(
            "UPDATE maintenance_rollouts
                SET status = CASE WHEN canary_verified_at IS NULL THEN 'canary' ELSE 'active' END,
                    pause_reason = NULL,
                    updated_at = NOW()
              WHERE id = $1 AND status = 'paused'",
        )
        .bind(rollout_id)
        .execute(runner.pool())
        .await?;
    }

    run_next_step(runner).await
}

async fn sync_rollout_targets(
    runner: &MaintenanceRunner,
    rollout: &ActiveRolloutRow,
    eligibilities: &[super::RepoEligibilityView],
) -> anyhow::Result<()> {
    for repo in eligibilities {
        if !repo.eligible || repo.repo_name == rollout.source_repo {
            continue;
        }
        if repo_matches_tags(
            &runner.repos_root().join(&repo.repo_name),
            &rollout.applicability_tags,
        ) {
            sqlx::query(
                "INSERT INTO maintenance_rollout_targets (rollout_id, repo_name, status)
                 VALUES ($1, $2, 'pending')
                 ON CONFLICT (rollout_id, repo_name) DO NOTHING",
            )
            .bind(rollout.id)
            .bind(&repo.repo_name)
            .execute(runner.pool())
            .await?;
        }
    }
    Ok(())
}

async fn rollout_cap_reached(pool: &Pool, rollout_id: Uuid) -> anyhow::Result<bool> {
    let adopted_24h: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM maintenance_rollout_targets
          WHERE rollout_id = $1
            AND status = 'adopted'
            AND updated_at >= NOW() - INTERVAL '24 hours'",
    )
    .bind(rollout_id)
    .fetch_one(pool)
    .await?;
    Ok(adopted_24h >= MAX_ROLLOUT_TARGETS_PER_24H)
}

async fn pick_next_target(
    runner: &MaintenanceRunner,
    rollout_id: Uuid,
    is_canary: bool,
    eligibilities: &[super::RepoEligibilityView],
) -> anyhow::Result<Option<String>> {
    let pending_repos: Vec<String> = sqlx::query_scalar(
        "SELECT repo_name FROM maintenance_rollout_targets
          WHERE rollout_id = $1 AND status = 'pending'
          ORDER BY repo_name",
    )
    .bind(rollout_id)
    .fetch_all(runner.pool())
    .await?;

    if pending_repos.is_empty() {
        let in_progress: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM maintenance_rollout_targets
              WHERE rollout_id = $1 AND status = 'in_progress'",
        )
        .bind(rollout_id)
        .fetch_one(runner.pool())
        .await?;
        if in_progress == 0 {
            sqlx::query(
                "UPDATE maintenance_rollouts
                    SET status = 'completed', updated_at = NOW()
                  WHERE id = $1",
            )
            .bind(rollout_id)
            .execute(runner.pool())
            .await?;
        }
        return Ok(None);
    }

    Ok(pending_repos
        .iter()
        .filter(|name| {
            eligibilities.iter().any(|e| {
                &e.repo_name == *name
                    && e.eligible
                    && !e.has_live_pty
                    && !e.breaker_tripped
                    && e.ci_state.as_deref() != Some("failed")
            })
        })
        .max_by_key(|name| {
            if is_canary {
                usize::from(detect_ecosystems(&runner.repos_root().join(name)).has_workflows)
            } else {
                0
            }
        })
        .cloned())
}

async fn apply_target_outcome(
    pool: &Pool,
    rollout_id: Uuid,
    target_repo: &str,
    is_canary: bool,
    outcome: &RunOutcome,
) -> anyhow::Result<()> {
    match outcome.status.as_str() {
        "pushed" => {
            sqlx::query(
                "UPDATE maintenance_rollout_targets
                    SET status = 'adopted',
                        run_id = $3,
                        adopted_sha = $4,
                        note = $5,
                        updated_at = NOW()
                  WHERE rollout_id = $1 AND repo_name = $2",
            )
            .bind(rollout_id)
            .bind(target_repo)
            .bind(outcome.run_id)
            .bind(outcome.pushed_sha.as_deref())
            .bind(outcome.summary.as_deref())
            .execute(pool)
            .await?;
            if is_canary {
                // Hold in `canary` until `reconcile_pending_push_outcomes`
                // verifies canary GitHub Actions CI passes green.
                sqlx::query(
                    "UPDATE maintenance_rollouts
                        SET canary_repo = $2,
                            canary_run_id = $3,
                            updated_at = NOW()
                      WHERE id = $1",
                )
                .bind(rollout_id)
                .bind(target_repo)
                .bind(outcome.run_id)
                .execute(pool)
                .await?;
            }
        }
        "no_changes" => {
            let note = outcome
                .rollout_decision
                .as_ref()
                .map(|d| d.note.as_str())
                .or(outcome.summary.as_deref())
                .unwrap_or("already compliant or not applicable");
            sqlx::query(
                "UPDATE maintenance_rollout_targets
                    SET status = 'not_applicable',
                        run_id = $3,
                        note = $4,
                        updated_at = NOW()
                  WHERE rollout_id = $1 AND repo_name = $2",
            )
            .bind(rollout_id)
            .bind(target_repo)
            .bind(outcome.run_id)
            .bind(note)
            .execute(pool)
            .await?;
        }
        _ => {
            let note = outcome
                .blocked_reason
                .as_deref()
                .or_else(|| outcome.rollout_decision.as_ref().map(|d| d.note.as_str()))
                .unwrap_or("blocked");
            sqlx::query(
                "UPDATE maintenance_rollout_targets
                    SET status = 'blocked',
                        run_id = $3,
                        note = $4,
                        updated_at = NOW()
                  WHERE rollout_id = $1 AND repo_name = $2",
            )
            .bind(rollout_id)
            .bind(target_repo)
            .bind(outcome.run_id)
            .bind(note)
            .execute(pool)
            .await?;
            if is_canary {
                sqlx::query(
                    "UPDATE maintenance_rollouts
                        SET status = 'paused',
                            canary_repo = $2,
                            canary_run_id = $3,
                            pause_reason = $4,
                            updated_at = NOW()
                      WHERE id = $1",
                )
                .bind(rollout_id)
                .bind(target_repo)
                .bind(outcome.run_id)
                .bind(format!("canary blocked on {target_repo}: {note}"))
                .execute(pool)
                .await?;
            }
        }
    }
    Ok(())
}

fn build_port_brief(rollout: &ActiveRolloutRow, target_repo: &str, is_canary: bool) -> String {
    let commit_hint = rollout
        .source_commit
        .as_deref()
        .map(|sha| format!(" (source commit `{sha}`)"))
        .unwrap_or_default();
    let canary_note = if is_canary {
        "This repository is the CANARY target for this ecosystem rollout. Extra care is required: \
         Sulion will wait for GitHub Actions CI on main to pass green before rolling out further."
    } else {
        "The canary for this ecosystem rollout passed CI cleanly. Adapt this convention carefully \
         to this repository's structure."
    };
    format!(
        "Port a Brain-detected ecosystem improvement to repository `{target_repo}`.\n\
         Rollout: {}\n\
         Origin: `{}`{commit_hint}\n\
         Tags: {}\n\
         {canary_note}\n\n\
         Summary:\n{}\n\n\
         Adaptation instructions:\n{}\n\n\
         Workflow:\n\
         1. Call sulion brain recall --tenant personal for `{target_repo}` FIRST. If Brain records a \
            repo-specific exception or deliberate reason NOT to apply this convention here, make \
            no edits, call sulion maintenance record-rollout-decision(outcome='not_applicable', \
            note=...) and sulion maintenance record-summary, then exit.\n\
         2. Inspect `{target_repo}`'s actual layout (do NOT blindly copy files from `{}`). If the \
            change is already present or genuinely does not apply, make no edits, call \
            sulion maintenance record-rollout-decision(outcome='not_applicable', note=...) and sulion maintenance record-summary, and exit.\n\
         3. Otherwise adapt the change cleanly, commit (`chore: ...`), run the repo's real local \
            validation commands (`cargo clippy`, `cargo test`, `pnpm test`, `Makefile` targets), \
            call `sulion maintenance report-validation` with the exact 40-char `git rev-parse HEAD` \
            SHA and `passed: true`, and push with `sulion maintenance push`. Watch the remote \
            GitHub Actions CI run for your pushed commit (`with-cred -- gh run list --commit <sha> \
            --limit 5` and `with-cred -- gh run watch <id> --exit-status`); if CI fails, inspect \
            `with-cred -- gh run view <id> --log-failed` and fix it in-session (up to 3 pushes \
            total). Once CI passes, call `sulion maintenance record-rollout-decision(outcome='adopted', note=...)` \
            and `sulion maintenance record-summary`.\n\
         4. If adapting causes test failures or conflicts that need a human decision, call \
            sulion maintenance request-attention (kind: `ecosystem_port_blocked`) and \
            sulion maintenance record-rollout-decision(outcome='blocked', note=...) instead of forcing a broken commit.",
        rollout.title,
        rollout.source_repo,
        rollout.applicability_tags.join(", "),
        rollout.summary,
        rollout.instructions,
        rollout.source_repo,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_stack_tags_against_repo_layout() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("backend")).unwrap();
        std::fs::write(dir.path().join("backend/Cargo.toml"), "[package]\n").unwrap();
        std::fs::write(
            dir.path().join("backend/clippy.toml"),
            "cognitive-complexity-threshold = 10\n",
        )
        .unwrap();

        assert!(repo_matches_tags(
            dir.path(),
            &["rust".to_owned(), "clippy".to_owned()]
        ));
        assert!(repo_matches_tags(
            dir.path(),
            &["rust".to_owned(), "cargo".to_owned()]
        ));
        assert!(!repo_matches_tags(
            dir.path(),
            &["rust".to_owned(), "pnpm".to_owned()]
        ));
        assert!(!repo_matches_tags(dir.path(), &["unknown-only".to_owned()]));
    }
}
