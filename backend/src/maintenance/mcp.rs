//! Private loopback MCP server attached to each autonomous maintenance bot run.
//!
//! Keeps structured outcomes (validation records, attention requests, summaries,
//! rollout decisions) in typed tool calls rather than parsing final agent prose,
//! and exposes read-only Brain recall so bots honor repo-scoped exceptions.

use std::sync::Arc;

use axum::Router;
use rmcp::{
    model::{
        CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, ListToolsResult,
        PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
    },
    service::RequestContext,
    transport::streamable_http_server::{
        session::local::LocalSessionManager, StreamableHttpServerConfig, StreamableHttpService,
    },
    ErrorData, RoleServer, ServerHandler,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::Mutex;

use crate::brain::{effective_knowledge, search, EffectiveQuery, SearchQuery};
use crate::db::Pool;
use crate::notifications::NotificationSeverity;

use super::gate::ValidationRecord;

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

#[derive(Debug, Default, Clone)]
pub struct RunTelemetry {
    pub validations: Vec<ValidationRecord>,
    pub attention: Option<AttentionRequest>,
    pub summary: Option<String>,
    pub rollout_decision: Option<RolloutDecision>,
}

#[derive(Clone)]
pub struct MaintenanceMcp {
    pool: Pool,
    repo_name: String,
    telemetry: Arc<Mutex<RunTelemetry>>,
}

impl MaintenanceMcp {
    pub fn new(pool: Pool, repo_name: impl Into<String>) -> Self {
        Self {
            pool,
            repo_name: repo_name.into(),
            telemetry: Arc::new(Mutex::new(RunTelemetry::default())),
        }
    }

    pub async fn snapshot(&self) -> RunTelemetry {
        self.telemetry.lock().await.clone()
    }

    pub fn into_loopback_router(
        self,
        path: &str,
        allowed_hosts: Vec<String>,
    ) -> (Router, StreamableHttpServerConfig) {
        let mut config = StreamableHttpServerConfig::default()
            .with_legacy_session_mode(false)
            .with_json_response(true)
            .with_max_request_body_bytes(256 * 1024);
        if !allowed_hosts.is_empty() {
            config = config
                .with_allowed_hosts(allowed_hosts)
                .enforce_origin_validation();
        }
        let handler = self;
        let service = StreamableHttpService::new(
            move || Ok(handler.clone()),
            Arc::new(LocalSessionManager::default()),
            config.clone(),
        );
        let router = Router::new().route_service(path, service);
        (router, config)
    }
}

#[derive(Deserialize, JsonSchema)]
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

#[derive(Deserialize, JsonSchema)]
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

#[derive(Deserialize, JsonSchema)]
struct RecordSummaryParams {
    /// Concise summary of changes made or why no changes were needed.
    summary: String,
}

#[derive(Deserialize, JsonSchema)]
struct RecordRolloutDecisionParams {
    /// One of `adopted`, `not_applicable`, or `blocked`.
    outcome: String,
    /// Short explanation (e.g. already configured, incompatible stack, test failure).
    note: String,
}

impl ServerHandler for MaintenanceMcp {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
    }

    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(vec![
            tool::<ReportValidationParams>(
                "report_validation",
                "Record a validation command run against the final committed HEAD SHA. Required before Sulion's push gate will push to main.",
            ),
            tool::<RequestAttentionParams>(
                "request_attention",
                "Escalate to a Sulion notification instead of pushing to main. Preserves the isolated worktree for user review.",
            ),
            tool::<RecordSummaryParams>(
                "record_summary",
                "Record a concise summary of what this maintenance run did.",
            ),
            tool::<RecordRolloutDecisionParams>(
                "record_rollout_decision",
                "For Brain ecosystem rollout runs: record whether the target repo adopted the change, is not_applicable/already compliant, or is blocked.",
            ),
            tool::<EffectiveQuery>(
                "recall_knowledge",
                "Recall Brain mandatory guidance and relevant memories for this repository before editing.",
            ),
            tool::<SearchQuery>(
                "search_knowledge",
                "Search Brain memories for prior decisions, conventions, or repo-specific exceptions.",
            ),
        ]))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let name = request.name.as_ref();
        let args = Value::Object(request.arguments.unwrap_or_default());
        let outcome = self.dispatch(name, args).await;
        match outcome {
            Ok(value) => Ok(CallToolResponse::from(CallToolResult::success(vec![
                ContentBlock::text(serde_json::to_string_pretty(&value).unwrap_or_default()),
            ]))),
            Err(message) => Ok(CallToolResponse::from(CallToolResult::error(vec![
                ContentBlock::text(message),
            ]))),
        }
    }
}

impl MaintenanceMcp {
    async fn dispatch(&self, name: &str, args: Value) -> Result<Value, String> {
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
                self.telemetry.lock().await.validations.push(record.clone());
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
                self.telemetry.lock().await.attention = Some(req.clone());
                Ok(json!({ "recorded": true, "attention": req }))
            }
            "record_summary" => {
                let p: RecordSummaryParams =
                    serde_json::from_value(args).map_err(|e| format!("invalid params: {e}"))?;
                let summary = p.summary.trim().to_owned();
                self.telemetry.lock().await.summary = Some(summary.clone());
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
                self.telemetry.lock().await.rollout_decision = Some(decision.clone());
                Ok(json!({ "recorded": true, "decision": decision }))
            }
            "recall_knowledge" => {
                let mut query: EffectiveQuery =
                    serde_json::from_value(args).map_err(|e| format!("invalid params: {e}"))?;
                if query.repository.is_none() {
                    query.repository = Some(self.repo_name.clone());
                }
                let result = effective_knowledge(&self.pool, query)
                    .await
                    .map_err(|e| e.to_string())?;
                Ok(json!(result))
            }
            "search_knowledge" => {
                let query: SearchQuery =
                    serde_json::from_value(args).map_err(|e| format!("invalid params: {e}"))?;
                let result = search(&self.pool, query, None)
                    .await
                    .map_err(|e| e.to_string())?;
                Ok(json!(result))
            }
            _ => Err(format!("unknown maintenance tool `{name}`")),
        }
    }
}

fn tool<T: JsonSchema>(name: &'static str, description: &'static str) -> Tool {
    let schema = schemars::schema_for!(T);
    let value = serde_json::to_value(schema).unwrap_or_else(|_| json!({ "type": "object" }));
    let object = value
        .as_object()
        .cloned()
        .unwrap_or_else(serde_json::Map::new);
    Tool::new(name, description, Arc::new(object))
}
