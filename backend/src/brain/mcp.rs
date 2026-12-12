//! Shared MCP server exposing Brain knowledge, episodes, inquiries, and
//! Sulion activity discovery over `rmcp`.

use std::sync::Arc;

use axum::Router;
use chrono::{DateTime, Utc};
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
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::cli_http::{bearer_headers, build_url, env_optional, insert_header};
use crate::db::Pool;
use crate::ingest::jobs::JobHandle;

use super::activity::{self, ActivitySearchQuery, LeadsQuery, MarkReviewedInput, OpenTurnQuery};
use super::episodes::{self, CreateEpisodeInput, ListEpisodesQuery, UpdateEpisodeInput};
use super::inquiries::{self, ListInquiriesQuery, OpenInquiryInput, UpdateInquiryInput};
use super::{
    effective_knowledge_with_options, get, history, link, related, save_with_job, search,
    EffectiveQuery, Error, RecallContext, Relation, RevisionInput, SearchQuery,
};

pub const SHARED_TOOL_NAMES: &[&str] = &[
    "recall_knowledge",
    "search_knowledge",
    "get_memory",
    "memory_history",
    "memory_related",
    "create_memory",
    "revise_memory",
    "link_memories",
    "list_episodes",
    "get_episode",
    "upsert_episode",
    "list_inquiries",
    "get_inquiry",
    "open_inquiry",
    "resolve_inquiry",
    "list_activity_leads",
    "search_activity",
    "open_turn",
    "record_observation",
    "get_repo_ci_status",
];

pub const REFLECTION_TOOL_NAMES: &[&str] = &[
    "mark_reviewed",
    "get_backfill_status",
    "advance_backfill_cursor",
    "propose_ecosystem_rollout",
];

#[derive(Clone)]
pub struct RetrievalEndpoint {
    pub url: String,
    pub token: String,
}

impl RetrievalEndpoint {
    pub fn from_env() -> Option<Self> {
        Some(Self {
            url: env_optional("SULION_RETRIEVAL_URL")?,
            token: env_optional("SULION_RETRIEVAL_TOKEN")?,
        })
    }
}

#[derive(Clone)]
pub struct BrainMcp {
    pool: Pool,
    actor: String,
    reflection_job_id: Option<i64>,
    cognition_session_uuid: Option<Uuid>,
    job_handle: Option<Arc<JobHandle>>,
    recall_context: Option<RecallContext>,
    retrieval: Option<RetrievalEndpoint>,
    enable_review_checkpoints: bool,
}

impl BrainMcp {
    pub fn new(pool: Pool, actor: impl Into<String>) -> Self {
        Self {
            pool,
            actor: actor.into(),
            reflection_job_id: None,
            cognition_session_uuid: None,
            job_handle: None,
            recall_context: None,
            retrieval: None,
            enable_review_checkpoints: false,
        }
    }

    pub fn with_cognition_session(mut self, session_uuid: Uuid) -> Self {
        self.cognition_session_uuid = Some(session_uuid);
        self
    }

    pub fn with_reflection_job(mut self, job_id: i64) -> Self {
        self.reflection_job_id = Some(job_id);
        self.enable_review_checkpoints = true;
        self
    }

    pub fn with_job_handle(mut self, job: Arc<JobHandle>) -> Self {
        self.reflection_job_id = Some(job.id());
        self.job_handle = Some(job);
        self.enable_review_checkpoints = true;
        self
    }

    pub fn with_recall_context(mut self, ctx: RecallContext) -> Self {
        self.recall_context = Some(ctx);
        self
    }

    pub fn with_retrieval(mut self, retrieval: Option<RetrievalEndpoint>) -> Self {
        self.retrieval = retrieval;
        self
    }

    /// Mount this Brain MCP handler on an Axum router at `path` for loopback
    /// agent sessions and integration tests.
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
struct GetMemoryParams {
    memory_id: Uuid,
    revision: Option<i64>,
}

#[derive(Deserialize, JsonSchema)]
struct MemoryHistoryParams {
    memory_id: Uuid,
    before: Option<i64>,
    limit: Option<i64>,
}

#[derive(Deserialize, JsonSchema)]
struct CreateMemoryParams {
    id: Option<Uuid>,
    #[serde(flatten)]
    input: RevisionInput,
}

#[derive(Deserialize, JsonSchema)]
struct ReviseMemoryParams {
    memory_id: Uuid,
    expected_revision: i64,
    #[serde(flatten)]
    input: RevisionInput,
}

#[derive(Deserialize, JsonSchema)]
struct LinkMemoriesParams {
    memory_id: Uuid,
    expected_revision: i64,
    relation: Relation,
    change_reason: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
struct EpisodeIdParams {
    episode_id: Uuid,
}

#[derive(Deserialize, JsonSchema)]
struct UpsertEpisodeParams {
    /// Provide an existing episode_id to update or append evidence; omit to create a new episode.
    episode_id: Option<Uuid>,
    title: Option<String>,
    summary: Option<String>,
    repository: Option<String>,
    collection_id: Option<Uuid>,
    state: Option<episodes::EpisodeState>,
    #[serde(default)]
    evidence: Vec<episodes::EpisodeEvidenceInput>,
}

#[derive(Deserialize, JsonSchema)]
struct InquiryIdParams {
    inquiry_id: Uuid,
}

#[derive(Deserialize, JsonSchema)]
struct ResolveInquiryParams {
    inquiry_id: Uuid,
    #[serde(flatten)]
    update: UpdateInquiryInput,
}

#[derive(Deserialize, JsonSchema)]
struct EmptyParams {}

#[derive(Deserialize, JsonSchema)]
struct AdvanceBackfillParams {
    /// RFC3339 timestamp of the older edge of the 14-day historical slice you finished reviewing.
    covered_through: DateTime<Utc>,
}

#[derive(Deserialize, JsonSchema)]
struct ProposeEcosystemRolloutParams {
    /// Existing Brain memory UUID that records the evidence-backed convention.
    brain_memory_id: Uuid,
    /// Repository where the convention originated (e.g. `vellum-and-vector`).
    source_repo: String,
    /// Optional Git commit SHA in `source_repo` demonstrating the change.
    source_commit: Option<String>,
    /// Concise rollout title (e.g. `Fast Rust dev profile and Clippy complexity threshold 25`).
    title: String,
    /// Why this change improves peer repositories.
    summary: String,
    /// Concrete instructions for adapting the change to target repositories of the same stack.
    instructions: String,
    /// Stack tags required on target repos (subset of: rust, clippy, cargo, node, pnpm, typescript, python, terraform, github-actions, makefile).
    applicability_tags: Vec<String>,
}

impl ServerHandler for BrainMcp {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
    }

    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        let mut tools = vec![
            tool::<EffectiveQuery>(
                "recall_knowledge",
                "Recall effective mandatory guidance, relevant scoped memories, and unresolved conflicts for a repository/collection and applicability tags.",
            ),
            tool::<SearchQuery>(
                "search_knowledge",
                "Search Brain memories with lexical, scope, authority, kind, state, and point-in-time valid_at filters.",
            ),
            tool::<GetMemoryParams>(
                "get_memory",
                "Inspect a memory revision with its resolved evidence locators and semantic relations.",
            ),
            tool::<MemoryHistoryParams>(
                "memory_history",
                "List historical revisions of a memory.",
            ),
            tool::<GetMemoryParams>(
                "memory_related",
                "List outgoing and incoming semantic relations for a memory revision.",
            ),
            tool::<CreateMemoryParams>(
                "create_memory",
                "Create a new evidence-linked memory revision. Check existing knowledge first before creating a new claim.",
            ),
            tool::<ReviseMemoryParams>(
                "revise_memory",
                "Create the next revision of an existing memory using optimistic concurrency (expected_revision).",
            ),
            tool::<LinkMemoriesParams>(
                "link_memories",
                "Add a semantic relation (reinforces, refines, specializes, contradicts, supersedes, equivalent, complements, derived_from) from an existing memory revision to another revision.",
            ),
            tool::<ListEpisodesQuery>(
                "list_episodes",
                "Browse or search engineering episodes across sessions and repositories.",
            ),
            tool::<EpisodeIdParams>(
                "get_episode",
                "Inspect an episode, its ordered evidence sequence, and the memories derived from it.",
            ),
            tool::<UpsertEpisodeParams>(
                "upsert_episode",
                "Create a new multi-turn/multi-session episode or append new evidence and update summary/state on an existing episode_id.",
            ),
            tool::<ListInquiriesQuery>(
                "list_inquiries",
                "List open, investigating, or resolved Brain inquiries ordered by status and priority.",
            ),
            tool::<InquiryIdParams>(
                "get_inquiry",
                "Inspect a Brain inquiry and its supporting evidence.",
            ),
            tool::<OpenInquiryInput>(
                "open_inquiry",
                "Record an unresolved engineering question discovered during reflection, reconciliation, or coding.",
            ),
            tool::<ResolveInquiryParams>(
                "resolve_inquiry",
                "Update, resolve, or dismiss an inquiry, optionally linking the resulting memory and new evidence.",
            ),
            tool::<LeadsQuery>(
                "list_activity_leads",
                "Surface high-signal starting leads in a time window (default last 7 days): user follow-ups/errors, substantive plan changes, deployment outcomes, and open inquiries.",
            ),
            tool::<ActivitySearchQuery>(
                "search_activity",
                "Search or browse retained development turns across repositories, sessions, and harnesses (excluding cognition sessions).",
            ),
            tool::<OpenTurnQuery>(
                "open_turn",
                "Open a chosen turn's operations and paginated canonical blocks with durable evidence locators ready to cite.",
            ),
        ];
        if self.enable_review_checkpoints {
            tools.push(tool::<MarkReviewedInput>(
                "mark_reviewed",
                "Checkpoint reviewed turns, plan_events, and deployments so they do not reappear in future leads. Independent of memory writes.",
            ));
            tools.push(tool::<EmptyParams>(
                "get_backfill_status",
                "Check the historical backfill cursor and next 14-day slice window.",
            ));
            tools.push(tool::<AdvanceBackfillParams>(
                "advance_backfill_cursor",
                "Advance the historical backfill cursor backward to covered_through after finishing a 14-day historical slice.",
            ));
            tools.push(tool::<ProposeEcosystemRolloutParams>(
                "propose_ecosystem_rollout",
                "Queue a canary-gated cross-repo maintenance rollout for a durable, user-approved ecosystem improvement (e.g. Cargo dev profile, Clippy thresholds, test/CI conventions) backed by a Brain memory.",
            ));
            tools.push(tool::<super::reconcile::CandidateQuery>(
                "list_reconciliation_candidates",
                "List semantically similar active memory revision pairs that have not yet been compared or linked.",
            ));
            tools.push(tool::<super::reconcile::MarkCandidateReviewedInput>(
                "mark_reconciliation_reviewed",
                "Record that a candidate memory revision pair has been evaluated during reconciliation.",
            ));
        }
        tools.push(tool::<super::observations::RecordObservationInput>(
            "record_observation",
            "Record a structured repository_observation or execution_observation (commit SHA, path, command, exit code, output excerpt) for evidence citations.",
        ));
        tools.push(tool::<super::observations::RepoCiStatusQuery>(
            "get_repo_ci_status",
            "Read polled GitHub Actions CI status and recent DORA deployment outcomes from Postgres without needing GitHub credentials.",
        ));
        Ok(ListToolsResult::with_all_items(tools))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let arguments = Value::Object(request.arguments.unwrap_or_default());
        let result = self.dispatch_tool(request.name.as_ref(), arguments).await;
        Ok(match result {
            Ok(value) => CallToolResult::structured(value),
            Err(Error::Storage(err)) => {
                tracing::warn!(%err, "Brain MCP storage error");
                CallToolResult::error(vec![ContentBlock::text("Brain storage is unavailable")])
            }
            Err(err) => CallToolResult::error(vec![ContentBlock::text(err.to_string())]),
        }
        .into())
    }
}

impl BrainMcp {
    async fn dispatch_tool(&self, name: &str, arguments: Value) -> Result<Value, Error> {
        match name {
            "recall_knowledge" => self.recall_knowledge(decode(&arguments)?).await,
            "search_knowledge" => {
                let query: SearchQuery = decode(&arguments)?;
                Ok(json!(search(&self.pool, query, None).await?))
            }
            "get_memory" => {
                let p: GetMemoryParams = decode(&arguments)?;
                Ok(json!(get(&self.pool, p.memory_id, p.revision).await?))
            }
            "memory_history" => {
                let p: MemoryHistoryParams = decode(&arguments)?;
                Ok(json!(
                    history(&self.pool, p.memory_id, p.before, p.limit.unwrap_or(25)).await?
                ))
            }
            "memory_related" => {
                let p: GetMemoryParams = decode(&arguments)?;
                Ok(json!(related(&self.pool, p.memory_id, p.revision).await?))
            }
            "create_memory" => {
                let p: CreateMemoryParams = decode(&arguments)?;
                self.enforce_authority_bounds(&p.input)?;
                let id = p.id.unwrap_or_else(Uuid::new_v4);
                Ok(json!(
                    save_with_job(
                        &self.pool,
                        id,
                        None,
                        p.input,
                        &self.actor,
                        self.reflection_job_id,
                    )
                    .await?
                ))
            }
            "revise_memory" => {
                let p: ReviseMemoryParams = decode(&arguments)?;
                self.enforce_authority_bounds(&p.input)?;
                Ok(json!(
                    save_with_job(
                        &self.pool,
                        p.memory_id,
                        Some(p.expected_revision),
                        p.input,
                        &self.actor,
                        self.reflection_job_id,
                    )
                    .await?
                ))
            }
            "link_memories" => {
                let p: LinkMemoriesParams = decode(&arguments)?;
                Ok(json!(
                    link(
                        &self.pool,
                        p.memory_id,
                        p.expected_revision,
                        p.relation,
                        p.change_reason,
                        &self.actor,
                        self.reflection_job_id,
                    )
                    .await?
                ))
            }
            _ => self.dispatch_secondary(name, arguments).await,
        }
    }

    fn enforce_authority_bounds(&self, input: &RevisionInput) -> Result<(), Error> {
        if self.reflection_job_id.is_none() {
            return Ok(());
        }
        if input.mandatory {
            return Err(Error::Invalid(
                "background cognition cannot mint mandatory guidance; promote mandatory policies explicitly via CLI or UI",
            ));
        }
        match input.authority {
            super::Authority::Observation | super::Authority::Inference => Ok(()),
            super::Authority::User if self.actor == "brain:reflection" => {
                let has_primary_source = input.evidence.as_deref().is_some_and(|evs| {
                    evs.iter().any(|ev| {
                        matches!(
                            ev.source,
                            super::EvidenceSource::Block { .. }
                                | super::EvidenceSource::Turn { .. }
                                | super::EvidenceSource::PlanEvent { .. }
                        )
                    })
                });
                if !has_primary_source {
                    return Err(Error::Invalid(
                        "reflection requires direct block, turn, or plan_event evidence to record authority='user'",
                    ));
                }
                Ok(())
            }
            super::Authority::User | super::Authority::Project => Err(Error::Invalid(
                "background cognition cannot mint project authority or ungrounded user authority; use observation or inference",
            )),
        }
    }

    async fn recall_knowledge(&self, query: EffectiveQuery) -> Result<Value, Error> {
        if let Some(endpoint) = &self.retrieval {
            if query.q.as_deref().is_some_and(|s| !s.trim().is_empty()) {
                if let Ok(value) =
                    call_retrieval_effective(endpoint, &query, self.recall_context).await
                {
                    return Ok(value);
                }
            }
        }
        let out =
            effective_knowledge_with_options(&self.pool, query, None, self.recall_context).await?;
        Ok(json!(out))
    }

    async fn dispatch_secondary(&self, name: &str, arguments: Value) -> Result<Value, Error> {
        match name {
            "list_episodes" => {
                let query: ListEpisodesQuery = decode(&arguments)?;
                Ok(json!(episodes::list(&self.pool, query).await?))
            }
            "get_episode" => {
                let p: EpisodeIdParams = decode(&arguments)?;
                Ok(json!(episodes::get(&self.pool, p.episode_id).await?))
            }
            "upsert_episode" => self.upsert_episode(decode(&arguments)?).await,
            "list_inquiries" => {
                let query: ListInquiriesQuery = decode(&arguments)?;
                Ok(json!(inquiries::list(&self.pool, query).await?))
            }
            "get_inquiry" => {
                let p: InquiryIdParams = decode(&arguments)?;
                Ok(json!(inquiries::get(&self.pool, p.inquiry_id).await?))
            }
            "open_inquiry" => {
                let input: OpenInquiryInput = decode(&arguments)?;
                Ok(json!(
                    inquiries::open(&self.pool, input, &self.actor, self.reflection_job_id).await?
                ))
            }
            "resolve_inquiry" => {
                let p: ResolveInquiryParams = decode(&arguments)?;
                Ok(json!(
                    inquiries::update(&self.pool, p.inquiry_id, p.update).await?
                ))
            }
            "list_activity_leads" => {
                let query: LeadsQuery = decode(&arguments)?;
                Ok(json!(activity::list_leads(&self.pool, query).await?))
            }
            "search_activity" => {
                let query: ActivitySearchQuery = decode(&arguments)?;
                Ok(json!(activity::search_activity(&self.pool, query).await?))
            }
            "open_turn" => {
                let query: OpenTurnQuery = decode(&arguments)?;
                Ok(json!(activity::open_turn(&self.pool, query).await?))
            }
            "mark_reviewed" if self.enable_review_checkpoints => {
                let input: MarkReviewedInput = decode(&arguments)?;
                let receipt =
                    activity::mark_reviewed(&self.pool, input, self.reflection_job_id).await?;
                if let Some(job) = &self.job_handle {
                    for _ in 0..receipt.total() {
                        job.advance(None).await;
                    }
                }
                Ok(json!(receipt))
            }
            "get_backfill_status" if self.enable_review_checkpoints => {
                Ok(json!(activity::backfill_status(&self.pool).await?))
            }
            "advance_backfill_cursor" if self.enable_review_checkpoints => {
                let p: AdvanceBackfillParams = decode(&arguments)?;
                Ok(json!(
                    activity::advance_backfill_cursor(&self.pool, p.covered_through).await?
                ))
            }
            "propose_ecosystem_rollout" if self.enable_review_checkpoints => {
                let p: ProposeEcosystemRolloutParams = decode(&arguments)?;
                let rollout_id = crate::maintenance::ecosystem::propose_rollout(
                    &self.pool,
                    crate::maintenance::ecosystem::ProposeRolloutInput {
                        brain_memory_id: p.brain_memory_id,
                        source_repo: p.source_repo,
                        source_commit: p.source_commit,
                        title: p.title,
                        summary: p.summary,
                        instructions: p.instructions,
                        applicability_tags: p.applicability_tags,
                    },
                )
                .await
                .map_err(|err| Error::Storage(sqlx::Error::Protocol(err.to_string())))?;
                Ok(json!({ "rollout_id": rollout_id, "status": "canary" }))
            }
            "list_reconciliation_candidates" if self.enable_review_checkpoints => {
                let q: super::reconcile::CandidateQuery = decode(&arguments)?;
                Ok(json!(
                    super::reconcile::list_candidates(&self.pool, &q).await?
                ))
            }
            "mark_reconciliation_reviewed" if self.enable_review_checkpoints => {
                let input: super::reconcile::MarkCandidateReviewedInput = decode(&arguments)?;
                super::reconcile::mark_reviewed(&self.pool, input, &self.actor).await?;
                Ok(json!({ "reviewed": true }))
            }
            "record_observation" => {
                let input: super::observations::RecordObservationInput = decode(&arguments)?;
                let obs =
                    super::observations::record(&self.pool, input, self.cognition_session_uuid)
                        .await?;
                Ok(json!(obs))
            }
            "get_repo_ci_status" => {
                let query: super::observations::RepoCiStatusQuery = decode(&arguments)?;
                let status = super::observations::query_repo_ci_status(&self.pool, &query).await?;
                Ok(json!(status))
            }
            _ => Err(Error::Invalid("unknown Brain tool")),
        }
    }

    async fn upsert_episode(&self, p: UpsertEpisodeParams) -> Result<Value, Error> {
        let ep = if let Some(id) = p.episode_id {
            episodes::update(
                &self.pool,
                id,
                UpdateEpisodeInput {
                    title: p.title,
                    summary: p.summary,
                    state: p.state,
                    append_evidence: p.evidence,
                },
            )
            .await?
        } else {
            let title = p.title.ok_or(Error::Invalid("episode title is required"))?;
            let summary = p
                .summary
                .ok_or(Error::Invalid("episode summary is required"))?;
            episodes::create(
                &self.pool,
                CreateEpisodeInput {
                    id: None,
                    title,
                    summary,
                    repository: p.repository,
                    collection_id: p.collection_id,
                    state: p.state.unwrap_or_default(),
                    evidence: p.evidence,
                },
                &self.actor,
                self.reflection_job_id,
            )
            .await?
        };
        Ok(json!(ep))
    }
}

async fn call_retrieval_effective(
    endpoint: &RetrievalEndpoint,
    query: &EffectiveQuery,
    recall_context: Option<RecallContext>,
) -> anyhow::Result<Value> {
    let client = crate::node_protocol::tls::control_http_client();
    let url = build_url(
        &endpoint.url,
        "/v1/brain/effective",
        &[],
        "invalid retrieval URL",
    )?;
    let mut headers = bearer_headers(&endpoint.token, "invalid retrieval token header")?;
    if let Some(ctx) = recall_context {
        let pty = ctx.pty_session_id.map(|id| id.to_string());
        let session = ctx.agent_session_uuid.map(|id| id.to_string());
        insert_header(&mut headers, "x-sulion-pty-id", pty.as_deref())?;
        insert_header(
            &mut headers,
            "x-sulion-agent-session-id",
            session.as_deref(),
        )?;
    }
    let resp = client
        .post(url)
        .headers(headers)
        .json(query)
        .send()
        .await?
        .error_for_status()?;
    Ok(resp.json::<Value>().await?)
}

fn decode<T: DeserializeOwned>(arguments: &Value) -> Result<T, Error> {
    T::deserialize(arguments).map_err(|_| Error::Invalid("invalid tool arguments"))
}

fn tool<T: JsonSchema>(name: &'static str, description: &'static str) -> Tool {
    let schema = schemars::schema_for!(T).to_value();
    Tool::new(
        name,
        description,
        schema.as_object().cloned().expect("object tool schema"),
    )
}
