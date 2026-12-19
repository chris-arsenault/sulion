use super::gate::{self, DiffInspection, PushOutcome, ValidationRecord};
use super::BotKind;
use crate::correlate::{call, ControlRequest};
use crate::{db::Pool, notifications::NotificationSeverity};
use anyhow::{anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::ffi::OsString;
use std::path::Path;

pub const MAX_PUSHES_PER_RUN: usize = 3;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AttentionRequest {
    pub severity: NotificationSeverity,
    pub kind: String,
    pub title: String,
    pub summary: String,
    pub details: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RolloutDecision {
    pub outcome: String, // "adopted" | "not_applicable" | "blocked"
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PushRecord {
    pub pushed_sha: String,
    pub inspection: DiffInspection,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RunTelemetry {
    pub validations: Vec<ValidationRecord>,
    pub pushes: Vec<PushRecord>,
    pub attention: Option<AttentionRequest>,
    pub summary: Option<String>,
    pub rollout_decision: Option<RolloutDecision>,
}

#[derive(Deserialize)]
struct ReportValidationParams {
    /// Exact validation command executed (e.g. `make ci`, `cargo test`, `pnpm test`).
    command: String,
    /// Whether the command exited 0 cleanly.
    passed: bool,
    /// Full 40-char `git rev-parse HEAD` SHA that was validated.
    commit_sha: String,
    /// Short tail of command output for the audit record.
    output_tail: Option<String>,
}

#[derive(Deserialize)]
struct RequestAttentionParams {
    /// Severity: `info`, `warning`, or `action_required`.
    severity: Option<NotificationSeverity>,
    /// Machine category (e.g. `package_update_blocked`, `ci_heal_failed`, `ecosystem_port_blocked`).
    kind: Option<String>,
    /// Concise notification headline.
    title: String,
    /// Clear explanation of what was tried, what blocked, and what the user needs to decide.
    summary: String,
    /// Optional structured metadata (e.g. package versions, failing test names).
    details: Option<Value>,
}

#[derive(Deserialize)]
struct RecordSummaryParams {
    /// Concise summary of changes made or why no changes were needed.
    summary: String,
}

#[derive(Deserialize)]
struct RecordRolloutDecisionParams {
    /// One of `adopted`, `not_applicable`, or `blocked`.
    outcome: String,
    /// Short explanation (e.g. already configured, incompatible stack, test failure).
    note: String,
}
pub async fn report(
    pool: &Pool,
    pty: uuid::Uuid,
    name: &str,
    args: Value,
) -> anyhow::Result<Value> {
    if name == "push" {
        return push_for_session(pool, pty).await;
    }
    let mut tx = pool.begin().await?;
    let (id, sqlx::types::Json(mut report)) =
        sqlx::query_as::<_, (uuid::Uuid, sqlx::types::Json<RunTelemetry>)>(
            "SELECT m.id, m.details_json
           FROM maintenance_runs m JOIN pty_sessions p ON p.id=m.cognition_session_uuid
          WHERE m.cognition_session_uuid=$1 AND m.status='running' AND p.state='live'
          FOR UPDATE OF m",
        )
        .bind(pty)
        .fetch_one(&mut *tx)
        .await?;
    let result = report.record(name, args).map_err(anyhow::Error::msg)?;
    sqlx::query("UPDATE maintenance_runs SET details_json=$2 WHERE id=$1")
        .bind(id)
        .bind(sqlx::types::Json(report))
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(result)
}

#[derive(sqlx::FromRow)]
struct PushSessionRow {
    id: uuid::Uuid,
    bot_kind: String,
    base_sha: Option<String>,
    pushed_sha: Option<String>,
    working_dir: String,
    workspace_path: Option<String>,
    details_json: sqlx::types::Json<RunTelemetry>,
}

async fn push_for_session(pool: &Pool, pty: uuid::Uuid) -> anyhow::Result<Value> {
    let row: PushSessionRow = sqlx::query_as(
        "SELECT m.id, m.bot_kind, m.base_sha, m.pushed_sha,
                p.working_dir, w.path AS workspace_path, m.details_json
           FROM maintenance_runs m
           JOIN pty_sessions p ON p.id = m.cognition_session_uuid
           LEFT JOIN workspaces w ON w.id = m.workspace_id
          WHERE m.cognition_session_uuid = $1
            AND m.status = 'running'
            AND p.state = 'live'",
    )
    .bind(pty)
    .fetch_one(pool)
    .await?;

    let bot_kind = BotKind::parse(&row.bot_kind)
        .ok_or_else(|| anyhow!("unknown maintenance bot_kind `{}`", row.bot_kind))?;
    let base_sha = row
        .base_sha
        .as_deref()
        .ok_or_else(|| anyhow!("maintenance run is missing base_sha"))?;
    let pushes_used = row.details_json.0.pushes.len();
    if pushes_used >= MAX_PUSHES_PER_RUN {
        bail!(
            "push limit reached ({pushes_used}/{MAX_PUSHES_PER_RUN} pushes used in this run); \
             call `sulion maintenance request-attention` and exit cleanly"
        );
    }

    let worktree_str = row.workspace_path.as_deref().unwrap_or(&row.working_dir);
    let expected_remote = row.pushed_sha.as_deref().unwrap_or(base_sha);
    let outcome = gate::evaluate_and_push_from(
        Path::new(worktree_str),
        base_sha,
        expected_remote,
        bot_kind,
        &row.details_json.0.validations,
    )
    .await?;

    match outcome {
        PushOutcome::NoChanges => Ok(json!({
            "pushed": false,
            "no_changes": true,
            "pushes_used": pushes_used,
            "max_pushes": MAX_PUSHES_PER_RUN,
        })),
        PushOutcome::Blocked { reason, .. } => {
            bail!("push blocked: {reason}")
        }
        PushOutcome::Pushed {
            pushed_sha,
            inspection,
        } => {
            let mut tx = pool.begin().await?;
            let sqlx::types::Json(mut telemetry) =
                sqlx::query_scalar::<_, sqlx::types::Json<RunTelemetry>>(
                    "SELECT details_json FROM maintenance_runs
                      WHERE id = $1 AND status = 'running'
                      FOR UPDATE",
                )
                .bind(row.id)
                .fetch_one(&mut *tx)
                .await?;
            telemetry.pushes.push(PushRecord {
                pushed_sha: pushed_sha.clone(),
                inspection: inspection.clone(),
            });
            let pushes_used = telemetry.pushes.len();
            sqlx::query(
                "UPDATE maintenance_runs
                    SET head_sha = $2,
                        pushed_sha = $2,
                        actions_outcome = 'pending',
                        details_json = $3
                  WHERE id = $1",
            )
            .bind(row.id)
            .bind(&pushed_sha)
            .bind(sqlx::types::Json(telemetry))
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
            Ok(json!({
                "pushed": true,
                "pushed_sha": pushed_sha,
                "pushes_used": pushes_used,
                "max_pushes": MAX_PUSHES_PER_RUN,
                "inspection": inspection,
            }))
        }
    }
}

impl RunTelemetry {
    fn record(&mut self, name: &str, args: Value) -> Result<Value, String> {
        match name {
            "report_validation" => {
                let p: ReportValidationParams =
                    serde_json::from_value(args).map_err(|e| format!("invalid params: {e}"))?;
                let sha = p.commit_sha.trim().to_owned();
                if sha.len() != 40 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err("commit_sha must be a full 40-char git SHA".to_owned());
                }
                let record = ValidationRecord {
                    command: p.command.trim().to_owned(),
                    passed: p.passed,
                    commit_sha: sha,
                    output_tail: p.output_tail.map(|s| s.chars().take(1000).collect()),
                };
                self.validations.push(record.clone());
                Ok(json!({ "recorded": true, "validation": record }))
            }
            "request_attention" => {
                let p: RequestAttentionParams =
                    serde_json::from_value(args).map_err(|e| format!("invalid params: {e}"))?;
                let req = AttentionRequest {
                    severity: p.severity.unwrap_or(NotificationSeverity::ActionRequired),
                    kind: p.kind.unwrap_or_else(|| "maintenance_attention".to_owned()),
                    title: p.title.trim().to_owned(),
                    summary: p.summary.trim().to_owned(),
                    details: p.details.unwrap_or_else(|| json!({})),
                };
                if req.title.is_empty() || req.summary.is_empty() {
                    return Err("title and summary are required".to_owned());
                }
                self.attention = Some(req.clone());
                Ok(json!({ "recorded": true, "attention": req }))
            }
            "record_summary" => {
                let p: RecordSummaryParams =
                    serde_json::from_value(args).map_err(|e| format!("invalid params: {e}"))?;
                let summary = p.summary.trim().to_owned();
                self.summary = Some(summary.clone());
                Ok(json!({ "recorded": true, "summary": summary }))
            }
            "record_rollout_decision" => {
                let p: RecordRolloutDecisionParams =
                    serde_json::from_value(args).map_err(|e| format!("invalid params: {e}"))?;
                if !matches!(p.outcome.as_str(), "adopted" | "not_applicable" | "blocked") {
                    return Err("outcome must be adopted, not_applicable, or blocked".to_owned());
                }
                let decision = RolloutDecision {
                    outcome: p.outcome,
                    note: p.note.trim().to_owned(),
                };
                self.rollout_decision = Some(decision.clone());
                Ok(json!({ "recorded": true, "decision": decision }))
            }
            _ => Err("unknown maintenance report".into()),
        }
    }
}

pub async fn run_cli(args: &[OsString]) -> anyhow::Result<i32> {
    if args.is_empty() || args[0] == "help" {
        println!(
            "sulion maintenance <command> ['<JSON object>']\n\
             report-validation (command, passed, commit_sha, output_tail?)\n\
             push (runs push gate and pushes HEAD to origin/main, up to {MAX_PUSHES_PER_RUN}x per run)\n\
             record-summary (summary)\n\
             request-attention (title, summary, kind?, severity?, details?)\n\
             record-rollout-decision (outcome, note)"
        );
        return Ok(0);
    }
    let (name, args_val) = match args {
        [cmd] if cmd == "push" => ("push".to_owned(), json!({})),
        [cmd, input] => (
            cmd.to_string_lossy().replace('-', "_"),
            serde_json::from_str(&input.to_string_lossy())?,
        ),
        _ => bail!(
            "expected command and JSON (or `sulion maintenance push`), see sulion maintenance help"
        ),
    };
    let res = call(ControlRequest::MaintenanceReport {
        name,
        args: args_val,
    })
    .await?;
    if !res.ok {
        bail!("{}", res.error.unwrap_or_default())
    }
    println!("{}", res.data.unwrap_or_default());
    Ok(0)
}
