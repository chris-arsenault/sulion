//! Mechanical push gate enforced by Sulion in Rust before any maintenance
//! bot commit can be pushed to `origin/main`.
//!
//! Agents run inside isolated worktrees with `remote.origin.pushurl` disabled.
//! Only this gate inspects the final diff, verifies recorded post-commit
//! validation, checks fast-forward safety against current `origin/main`, and
//! executes `git push origin HEAD:refs/heads/main`.

use std::path::Path;

use anyhow::{bail, Context};
use serde::{Deserialize, Serialize};
use tokio::process::Command;

use super::BotKind;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ValidationRecord {
    pub command: String,
    pub passed: bool,
    pub commit_sha: String,
    pub output_tail: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiffInspection {
    pub files_changed: usize,
    pub non_lockfile_lines_changed: usize,
    pub changed_paths: Vec<String>,
    pub violations: Vec<String>,
}

#[derive(Debug, Clone)]
pub enum GateDecision {
    NoChanges,
    Blocked {
        reason: String,
        head_sha: String,
        inspection: Option<DiffInspection>,
    },
    ReadyToPush {
        head_sha: String,
        inspection: DiffInspection,
    },
}

#[derive(Debug, Clone)]
pub enum PushOutcome {
    NoChanges,
    Blocked {
        reason: String,
        head_sha: String,
        inspection: Option<DiffInspection>,
    },
    Pushed {
        pushed_sha: String,
        inspection: DiffInspection,
    },
}

fn blast_radius_limits(kind: BotKind) -> (usize, usize) {
    match kind {
        BotKind::PackageUpdates => (35, 1500),
        BotKind::CiHeal => (25, 1200),
        BotKind::EcosystemPort => (25, 800),
        BotKind::StaleDeploy => (15, 500),
    }
}

fn is_lockfile(path: &str) -> bool {
    let file = Path::new(path)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(path);
    matches!(
        file,
        "Cargo.lock"
            | "pnpm-lock.yaml"
            | "package-lock.json"
            | "yarn.lock"
            | "uv.lock"
            | "poetry.lock"
            | "flake.lock"
            | "Gemfile.lock"
    )
}

fn is_test_file(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with("_test.rs")
        || lower.ends_with(".test.ts")
        || lower.ends_with(".test.tsx")
        || lower.ends_with(".test.js")
        || lower.ends_with(".spec.ts")
        || lower.ends_with(".spec.tsx")
        || lower.starts_with("tests/")
        || lower.contains("/tests/")
        || Path::new(&lower)
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|name| name.starts_with("test_") && name.ends_with(".py"))
}

fn is_forbidden_path(path: &str) -> Option<&'static str> {
    let lower = path.to_ascii_lowercase();
    let file = Path::new(&lower)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(&lower);
    if (lower.starts_with("migrations/") || lower.contains("/migrations/"))
        && lower.ends_with(".sql")
    {
        return Some("database migration SQL changes require human review");
    }
    if (file == ".env" || file.starts_with(".env."))
        && !file.ends_with(".example")
        && !file.ends_with(".sample")
    {
        return Some("environment secret file cannot be auto-pushed");
    }
    if lower.ends_with(".pem")
        || lower.ends_with(".key")
        || file.starts_with("id_ed25519")
        || file.starts_with("id_rsa")
    {
        return Some("private key material cannot be auto-pushed");
    }
    None
}

fn is_workflow_file(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.starts_with(".github/workflows/") && (lower.ends_with(".yml") || lower.ends_with(".yaml"))
}

fn is_terraform_file(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".tf") || lower.ends_with(".tfvars")
}

fn is_script_or_build_file(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let file = Path::new(&lower)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(&lower);
    file == "makefile"
        || is_workflow_file(&lower)
        || lower.starts_with("scripts/")
        || lower.ends_with(".sh")
}

fn contains_secret_pattern(line: &str) -> bool {
    if line.contains("BEGIN PRIVATE KEY")
        || line.contains("BEGIN RSA PRIVATE KEY")
        || line.contains("BEGIN OPENSSH PRIVATE KEY")
        || line.contains("BEGIN EC PRIVATE KEY")
    {
        return true;
    }
    for prefix in ["ghp_", "github_pat_", "gho_", "sk-ant-", "sk-proj-"] {
        if let Some(idx) = line.find(prefix) {
            let rest = &line[idx + prefix.len()..];
            let token_len = rest
                .bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
                .count();
            if token_len >= 16 {
                return true;
            }
        }
    }
    if let Some(idx) = line.find("AKIA") {
        let rest = &line[idx + 4..];
        let key_len = rest
            .bytes()
            .take_while(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
            .count();
        if key_len == 16 {
            return true;
        }
    }
    false
}

/// Pure diff inspection over `git diff --numstat`, `git diff --name-status`,
/// and `git diff -U0` output. Kept pure so every guardrail rule is unit-tested.
pub fn inspect_diff_text(
    bot_kind: BotKind,
    numstat: &str,
    name_status: &str,
    unified_patch: &str,
) -> DiffInspection {
    let mut violations = Vec::new();
    let mut changed_paths = Vec::new();
    let mut non_lockfile_lines_changed: usize = 0;

    for line in numstat.lines() {
        let mut parts = line.split('\t');
        let Some(added_str) = parts.next() else {
            continue;
        };
        let Some(deleted_str) = parts.next() else {
            continue;
        };
        let Some(path) = parts.next() else {
            continue;
        };
        let path = path.trim();
        if path.is_empty() {
            continue;
        }
        changed_paths.push(path.to_owned());
        if let Some(reason) = is_forbidden_path(path) {
            violations.push(format!("forbidden path `{path}`: {reason}"));
        }
        if !is_lockfile(path) {
            let added = added_str.parse::<usize>().unwrap_or(0);
            let deleted = deleted_str.parse::<usize>().unwrap_or(0);
            non_lockfile_lines_changed += added + deleted;
        }
    }

    for line in name_status.lines() {
        let mut parts = line.split('\t');
        let Some(status) = parts.next() else {
            continue;
        };
        let Some(path) = parts.next() else {
            continue;
        };
        if status.starts_with('D') && is_test_file(path.trim()) {
            violations.push(format!("deleted test file `{}`", path.trim()));
        }
    }

    let (max_files, max_lines) = blast_radius_limits(bot_kind);
    if changed_paths.len() > max_files {
        violations.push(format!(
            "diff touches {} files (limit for `{}` is {max_files})",
            changed_paths.len(),
            bot_kind.as_str()
        ));
    }
    if non_lockfile_lines_changed > max_lines {
        violations.push(format!(
            "diff changes {non_lockfile_lines_changed} non-lockfile lines (limit for `{}` is {max_lines})",
            bot_kind.as_str()
        ));
    }

    let mut current_file = String::new();
    for line in unified_patch.lines() {
        if let Some(rest) = line.strip_prefix("+++ b/") {
            current_file = rest.trim().to_owned();
            continue;
        }
        if line.starts_with("+++ ") || line.starts_with("--- ") {
            continue;
        }
        let Some(added) = line.strip_prefix('+') else {
            continue;
        };
        inspect_added_line(&current_file, added, &mut violations);
    }

    // Deduplicate identical violations while preserving order.
    let mut deduped = Vec::new();
    for v in violations {
        if !deduped.contains(&v) {
            deduped.push(v);
        }
    }

    DiffInspection {
        files_changed: changed_paths.len(),
        non_lockfile_lines_changed,
        changed_paths,
        violations: deduped,
    }
}

fn inspect_added_line(current_file: &str, added: &str, violations: &mut Vec<String>) {
    if is_lockfile(current_file) {
        return;
    }
    if contains_secret_pattern(added) {
        violations.push(format!("possible secret/token added in `{current_file}`"));
    }

    let trimmed = added.trim();
    if !current_file.ends_with(".md")
        && (trimmed.contains("#[ignore")
            || trimmed.contains("#[allow(clippy::all")
            || trimmed.contains("#[allow(warnings")
            || trimmed.contains("test.skip(")
            || trimmed.contains("it.skip(")
            || trimmed.contains("describe.skip(")
            || trimmed.starts_with("xit(")
            || trimmed.starts_with("xdescribe("))
    {
        violations.push(format!(
            "test or lint weakening added in `{current_file}`: `{trimmed}`"
        ));
    }

    if is_script_or_build_file(current_file)
        && (trimmed.contains("|| true") || trimmed.contains("--no-verify"))
    {
        violations.push(format!(
            "validation bypass (`|| true` / `--no-verify`) added in `{current_file}`"
        ));
    }

    if is_workflow_file(current_file) {
        let lower = trimmed.to_ascii_lowercase();
        if lower.contains("write-all")
            || lower.starts_with("permissions:")
            || lower.contains("pull_request_target")
            || lower.contains("id-token: write")
        {
            violations.push(format!(
                "workflow privilege escalation change in `{current_file}`: `{trimmed}`"
            ));
        }
    }

    if is_terraform_file(current_file) {
        let lower = trimmed.to_ascii_lowercase();
        for needle in [
            "aws_iam_",
            "iam_policy",
            "permissions_boundary",
            "security_group",
            "aws_kms_",
            "prevent_destroy",
            "force_destroy",
        ] {
            if lower.contains(needle) {
                violations.push(format!(
                    "sensitive Terraform IAM/security/destroy change (`{needle}`) in `{current_file}`"
                ));
                break;
            }
        }
    }
}

/// Evaluates all mechanical guardrails against an isolated worktree without
/// touching the remote yet.
pub async fn evaluate_worktree(
    worktree: &Path,
    base_sha: &str,
    bot_kind: BotKind,
    validations: &[ValidationRecord],
) -> anyhow::Result<GateDecision> {
    evaluate_worktree_from(worktree, base_sha, base_sha, bot_kind, validations).await
}

/// Evaluates all mechanical guardrails against an isolated worktree, checking
/// fast-forward progress from `expected_remote_sha` while inspecting the full
/// cumulative diff from `base_sha..HEAD`.
pub async fn evaluate_worktree_from(
    worktree: &Path,
    base_sha: &str,
    expected_remote_sha: &str,
    bot_kind: BotKind,
    validations: &[ValidationRecord],
) -> anyhow::Result<GateDecision> {
    let status = git_output(worktree, &["status", "--porcelain"]).await?;
    let head_sha = git_output(worktree, &["rev-parse", "HEAD"])
        .await?
        .trim()
        .to_owned();
    if !status.trim().is_empty() {
        return Ok(GateDecision::Blocked {
            reason: "working tree has uncommitted changes".to_owned(),
            head_sha,
            inspection: None,
        });
    }
    if head_sha == expected_remote_sha {
        return Ok(GateDecision::NoChanges);
    }

    let ancestor = Command::new("git")
        .current_dir(worktree)
        .args(["merge-base", "--is-ancestor", expected_remote_sha, "HEAD"])
        .status()
        .await
        .context("check expected_remote_sha ancestry")?;
    if !ancestor.success() {
        return Ok(GateDecision::Blocked {
            reason: format!(
                "HEAD ({head_sha}) is not a fast-forward descendant of {expected_remote_sha}"
            ),
            head_sha,
            inspection: None,
        });
    }

    let validated_head = validations
        .iter()
        .any(|v| v.passed && v.commit_sha.trim() == head_sha);
    if !validated_head {
        return Ok(GateDecision::Blocked {
            reason: format!(
                "no passing validation was recorded for final commit {}",
                &head_sha[..head_sha.len().min(10)]
            ),
            head_sha,
            inspection: None,
        });
    }

    let range = format!("{base_sha}..{head_sha}");
    let numstat = git_output(worktree, &["diff", "--numstat", &range]).await?;
    let name_status = git_output(worktree, &["diff", "--name-status", &range]).await?;
    let patch = git_output(worktree, &["diff", "-U0", "--no-color", &range]).await?;
    let inspection = inspect_diff_text(bot_kind, &numstat, &name_status, &patch);
    if !inspection.violations.is_empty() {
        return Ok(GateDecision::Blocked {
            reason: inspection.violations.join("; "),
            head_sha,
            inspection: Some(inspection),
        });
    }

    Ok(GateDecision::ReadyToPush {
        head_sha,
        inspection,
    })
}

/// Evaluates the worktree and—if all guardrails pass and `origin/main` has not
/// advanced—pushes fast-forward to `origin/main`.
pub async fn evaluate_and_push(
    worktree: &Path,
    base_sha: &str,
    bot_kind: BotKind,
    validations: &[ValidationRecord],
) -> anyhow::Result<PushOutcome> {
    evaluate_and_push_from(worktree, base_sha, base_sha, bot_kind, validations).await
}

/// Evaluates the worktree against cumulative `base_sha..HEAD` guardrails and—if
/// `origin/main` is still at `expected_remote_sha`—pushes fast-forward to
/// `origin/main`.
pub async fn evaluate_and_push_from(
    worktree: &Path,
    base_sha: &str,
    expected_remote_sha: &str,
    bot_kind: BotKind,
    validations: &[ValidationRecord],
) -> anyhow::Result<PushOutcome> {
    match evaluate_worktree_from(
        worktree,
        base_sha,
        expected_remote_sha,
        bot_kind,
        validations,
    )
    .await?
    {
        GateDecision::NoChanges => Ok(PushOutcome::NoChanges),
        GateDecision::Blocked {
            reason,
            head_sha,
            inspection,
        } => Ok(PushOutcome::Blocked {
            reason,
            head_sha,
            inspection,
        }),
        GateDecision::ReadyToPush {
            head_sha,
            inspection,
        } => {
            // Re-fetch origin/main right before pushing so we never race or
            // overwrite fresh human commits.
            git_output(worktree, &["fetch", "origin", "main"]).await?;
            let remote_sha = git_output(worktree, &["rev-parse", "origin/main"])
                .await?
                .trim()
                .to_owned();
            if remote_sha != expected_remote_sha {
                return Ok(PushOutcome::Blocked {
                    reason: format!(
                        "origin/main moved from {} to {} while bot was running; skipping push",
                        &expected_remote_sha[..expected_remote_sha.len().min(10)],
                        &remote_sha[..remote_sha.len().min(10)]
                    ),
                    head_sha,
                    inspection: Some(inspection),
                });
            }

            let push = Command::new("git")
                .current_dir(worktree)
                .args(["push", "origin", "HEAD:refs/heads/main"])
                .output()
                .await
                .context("execute git push origin HEAD:refs/heads/main")?;
            if !push.status.success() {
                let stderr = String::from_utf8_lossy(&push.stderr).trim().to_owned();
                return Ok(PushOutcome::Blocked {
                    reason: format!("git push rejected: {stderr}"),
                    head_sha,
                    inspection: Some(inspection),
                });
            }

            Ok(PushOutcome::Pushed {
                pushed_sha: head_sha,
                inspection,
            })
        }
    }
}

async fn git_output(cwd: &Path, args: &[&str]) -> anyhow::Result<String> {
    let output = Command::new("git")
        .current_dir(cwd)
        .args(args)
        .output()
        .await
        .with_context(|| format!("run git {:?}", args))?;
    if !output.status.success() {
        bail!(
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_migrations_secrets_iam_and_test_weakening() {
        let numstat = "10\t0\tbackend/migrations/0111_drop.sql\n\
                       5000\t2000\tCargo.lock\n\
                       4\t0\tinfra/main.tf\n\
                       2\t0\tsrc/lib.rs\n";
        let name_status = "A\tbackend/migrations/0111_drop.sql\n\
                           D\tbackend/tests/auth_test.rs\n";
        let patch = "\
+++ b/infra/main.tf
+resource \"aws_iam_role_policy\" \"admin\" {}
+++ b/src/lib.rs
+#[ignore]
+const TOKEN: &str = \"ghp_1234567890abcdef1234567890\";
";
        let report = inspect_diff_text(BotKind::CiHeal, numstat, name_status, patch);
        // Cargo.lock lines are excluded from the non-lockfile line budget.
        assert_eq!(report.non_lockfile_lines_changed, 16);
        assert!(report
            .violations
            .iter()
            .any(|v| v.contains("migration SQL")));
        assert!(report
            .violations
            .iter()
            .any(|v| v.contains("deleted test file")));
        assert!(report.violations.iter().any(|v| v.contains("aws_iam_")));
        assert!(report
            .violations
            .iter()
            .any(|v| v.contains("test or lint weakening")));
        assert!(report
            .violations
            .iter()
            .any(|v| v.contains("possible secret/token")));
    }

    #[test]
    fn allows_clean_cargo_profile_and_clippy_update() {
        let numstat = "7\t0\tCargo.toml\n1\t1\tclippy.toml\n400\t350\tCargo.lock\n";
        let name_status = "M\tCargo.toml\nM\tclippy.toml\nM\tCargo.lock\n";
        let patch = "\
+++ b/Cargo.toml
+[profile.dev]
+debug = \"line-tables-only\"
+[profile.dev.package.\"*\"]
+opt-level = 2
+debug = 0
+++ b/clippy.toml
+cognitive-complexity-threshold = 25
";
        let report = inspect_diff_text(BotKind::EcosystemPort, numstat, name_status, patch);
        assert!(report.violations.is_empty(), "{:?}", report.violations);
        assert_eq!(report.files_changed, 3);
        assert_eq!(report.non_lockfile_lines_changed, 9);
    }

    #[tokio::test]
    async fn end_to_end_push_gate_against_bare_remote() {
        let tmp = tempfile::tempdir().unwrap();
        let bare = tmp.path().join("origin.git");
        let work = tmp.path().join("work");
        assert!(Command::new("git")
            .args(["init", "--bare", "-b", "main"])
            .arg(&bare)
            .status()
            .await
            .unwrap()
            .success());
        assert!(Command::new("git")
            .args(["clone"])
            .arg(&bare)
            .arg(&work)
            .status()
            .await
            .unwrap()
            .success());
        for args in [
            vec!["config", "user.name", "Sulion Bot"],
            vec!["config", "user.email", "bot@sulion.local"],
        ] {
            git_output(&work, &args).await.unwrap();
        }
        std::fs::write(
            work.join("clippy.toml"),
            "cognitive-complexity-threshold = 10\n",
        )
        .unwrap();
        git_output(&work, &["add", "."]).await.unwrap();
        git_output(&work, &["commit", "-m", "initial"])
            .await
            .unwrap();
        git_output(&work, &["push", "origin", "main"])
            .await
            .unwrap();
        let base_sha = git_output(&work, &["rev-parse", "HEAD"])
            .await
            .unwrap()
            .trim()
            .to_owned();

        // Update clippy.toml and commit
        std::fs::write(
            work.join("clippy.toml"),
            "cognitive-complexity-threshold = 25\n",
        )
        .unwrap();
        git_output(&work, &["add", "."]).await.unwrap();
        git_output(&work, &["commit", "-m", "chore: raise clippy threshold"])
            .await
            .unwrap();
        let head_sha = git_output(&work, &["rev-parse", "HEAD"])
            .await
            .unwrap()
            .trim()
            .to_owned();

        // Without passing validation -> blocked
        let blocked = evaluate_and_push(&work, &base_sha, BotKind::EcosystemPort, &[])
            .await
            .unwrap();
        assert!(matches!(blocked, PushOutcome::Blocked { .. }));

        // With passing validation for exact HEAD -> pushed cleanly to bare origin/main
        let pushed = evaluate_and_push(
            &work,
            &base_sha,
            BotKind::EcosystemPort,
            &[ValidationRecord {
                command: "cargo clippy".to_owned(),
                passed: true,
                commit_sha: head_sha.clone(),
                output_tail: Some("ok".to_owned()),
            }],
        )
        .await
        .unwrap();
        match pushed {
            PushOutcome::Pushed { pushed_sha, .. } => assert_eq!(pushed_sha, head_sha),
            other => panic!("expected Pushed, got {other:?}"),
        }
        let bare_head = git_output(&bare, &["rev-parse", "refs/heads/main"])
            .await
            .unwrap()
            .trim()
            .to_owned();
        assert_eq!(bare_head, head_sha);
    }
}
