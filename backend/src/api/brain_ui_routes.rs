//! Control-plane REST routes powering the exploratory Brain UI, cognition job
//! schedules/triggers, reconciliation review, recall effectiveness, and native
//! harness memory file management.

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::{
    routing::{get, post, put},
    Extension, Json, Router,
};
use serde::Deserialize;
use uuid::Uuid;

use super::node_proxy;
use super::routes::{ApiError, ApiResult};
use crate::auth::AuthenticatedUser;
use crate::brain::{
    self, effectiveness, harness_files, reconcile, schedules, Authority, EvidenceInput,
    EvidenceRole, EvidenceSource, KnowledgeKind, KnowledgeState, Relation, RevisionInput,
};
use crate::node_protocol::NodeRequestKind;
use crate::AppState;

pub(super) fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/brain/v1/overview", get(overview))
        .route("/brain/v1/reconciliation/candidates", get(candidates))
        .route("/brain/v1/reconciliation/reviewed", post(mark_reviewed))
        .route("/brain/v1/jobs", get(list_jobs))
        .route("/brain/v1/schedules", get(list_schedules))
        .route("/brain/v1/schedules/:kind", put(update_schedule))
        .route("/brain/v1/jobs/:kind/run", post(trigger_job))
        .route("/brain/v1/effectiveness", get(effectiveness_summary))
        .route("/brain/v1/feedback", post(record_feedback))
        .route("/brain/v1/memories/:id/link", post(link_memory))
        .route(
            "/brain/v1/harness-files",
            get(list_harness_files).put(write_harness_file),
        )
        .route("/brain/v1/harness-files/import", post(import_harness_file))
        .route(
            "/brain/v1/harness-files/publish",
            post(publish_to_harness_file),
        )
}

fn brain_error(error: brain::Error) -> ApiError {
    match error {
        brain::Error::Invalid(message) => ApiError::BadRequest(message.into()),
        brain::Error::NotFound => ApiError::NotFound,
        brain::Error::Conflict => ApiError::Conflict(error.to_string()),
        brain::Error::Storage(error) => ApiError::Db(error),
    }
}

async fn overview(State(state): State<Arc<AppState>>) -> ApiResult<Json<schedules::BrainOverview>> {
    schedules::overview(&state.pool)
        .await
        .map(Json)
        .map_err(brain_error)
}

async fn candidates(
    State(state): State<Arc<AppState>>,
    Query(query): Query<reconcile::CandidateQuery>,
) -> ApiResult<Json<Vec<reconcile::ReconciliationCandidate>>> {
    reconcile::list_candidates(&state.pool, &query)
        .await
        .map(Json)
        .map_err(brain_error)
}

async fn mark_reviewed(
    State(state): State<Arc<AppState>>,
    Extension(user): Extension<AuthenticatedUser>,
    Json(input): Json<reconcile::MarkCandidateReviewedInput>,
) -> ApiResult<StatusCode> {
    reconcile::mark_reviewed(&state.pool, input, &user.sub)
        .await
        .map_err(brain_error)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct JobsQuery {
    limit: Option<i64>,
}

async fn list_jobs(
    State(state): State<Arc<AppState>>,
    Query(query): Query<JobsQuery>,
) -> ApiResult<Json<Vec<schedules::CognitionJobView>>> {
    schedules::list_recent_jobs(&state.pool, query.limit.unwrap_or(30))
        .await
        .map(Json)
        .map_err(brain_error)
}

async fn list_schedules(
    State(state): State<Arc<AppState>>,
) -> ApiResult<Json<Vec<schedules::JobScheduleView>>> {
    schedules::list_schedules(&state.pool)
        .await
        .map(Json)
        .map_err(brain_error)
}

async fn update_schedule(
    State(state): State<Arc<AppState>>,
    Path(kind): Path<String>,
    Json(input): Json<schedules::UpdateScheduleInput>,
) -> ApiResult<Json<schedules::JobScheduleView>> {
    schedules::update_schedule(&state.pool, &kind, input)
        .await
        .map(Json)
        .map_err(brain_error)
}

async fn trigger_job(
    State(state): State<Arc<AppState>>,
    Path(kind): Path<String>,
) -> ApiResult<Json<schedules::JobScheduleView>> {
    schedules::request_manual_run(&state.pool, &kind)
        .await
        .map(Json)
        .map_err(brain_error)
}

async fn effectiveness_summary(
    State(state): State<Arc<AppState>>,
) -> ApiResult<Json<effectiveness::EffectivenessSummary>> {
    effectiveness::summarize(&state.pool)
        .await
        .map(Json)
        .map_err(brain_error)
}

async fn record_feedback(
    State(state): State<Arc<AppState>>,
    Extension(user): Extension<AuthenticatedUser>,
    Json(input): Json<effectiveness::RecordFeedbackInput>,
) -> ApiResult<(StatusCode, Json<effectiveness::RecallFeedbackView>)> {
    let saved = effectiveness::record_feedback(&state.pool, input, &user.sub)
        .await
        .map_err(brain_error)?;
    Ok((StatusCode::CREATED, Json(saved)))
}

#[derive(Deserialize)]
struct LinkMemoryInput {
    expected_revision: i64,
    relation: Relation,
    change_reason: Option<String>,
}

async fn link_memory(
    State(state): State<Arc<AppState>>,
    Extension(user): Extension<AuthenticatedUser>,
    Path(id): Path<Uuid>,
    Json(input): Json<LinkMemoryInput>,
) -> ApiResult<Json<brain::Memory>> {
    brain::link(
        &state.pool,
        id,
        input.expected_revision,
        input.relation,
        input.change_reason,
        &user.sub,
        None,
    )
    .await
    .map(Json)
    .map_err(brain_error)
}

#[derive(Deserialize)]
struct HarnessFilesQuery {
    repo: Option<String>,
    include_content: Option<bool>,
}

async fn list_harness_files(
    State(state): State<Arc<AppState>>,
    Query(query): Query<HarnessFilesQuery>,
) -> ApiResult<Json<Vec<harness_files::HarnessFileEntry>>> {
    let node_id = node_proxy::default_node(&state).await?;
    let payload = serde_json::to_value(harness_files::ListHarnessFilesRequest {
        repo: query.repo,
        include_content: query.include_content.unwrap_or(true),
    })
    .map_err(|err| ApiError::Internal(err.into()))?;
    let raw =
        node_proxy::request(&state, node_id, NodeRequestKind::BrainHarnessFiles, payload).await?;
    let mut entries: Vec<harness_files::HarnessFileEntry> =
        serde_json::from_value(raw).map_err(|err| ApiError::Internal(err.into()))?;
    harness_files::attach_links(&state.pool, &mut entries)
        .await
        .map_err(ApiError::Internal)?;
    Ok(Json(entries))
}

async fn write_harness_file(
    State(state): State<Arc<AppState>>,
    Extension(user): Extension<AuthenticatedUser>,
    Json(req): Json<harness_files::WriteHarnessFileRequest>,
) -> ApiResult<Json<harness_files::WriteHarnessFileResult>> {
    let node_id = node_proxy::default_node(&state).await?;
    let payload = serde_json::to_value(&req).map_err(|err| ApiError::Internal(err.into()))?;
    let raw = node_proxy::request(
        &state,
        node_id,
        NodeRequestKind::BrainHarnessFileWrite,
        payload,
    )
    .await?;
    let written: harness_files::WriteHarnessFileResult =
        serde_json::from_value(raw).map_err(|err| ApiError::Internal(err.into()))?;
    let _ = harness_files::record_link(
        &state.pool,
        &written.id,
        &written.scope,
        written.repo_name.as_deref(),
        &written.harness,
        None,
        "linked",
        &written.sha256,
        &user.sub,
    )
    .await;
    Ok(Json(written))
}

#[derive(Deserialize)]
struct ImportHarnessFileInput {
    scope: String,
    repo_name: Option<String>,
    relative_path: String,
    harness: String,
    title: String,
    body: String,
    #[serde(default)]
    mandatory: bool,
    #[serde(default)]
    applicability: Vec<String>,
}

async fn import_harness_file(
    State(state): State<Arc<AppState>>,
    Extension(user): Extension<AuthenticatedUser>,
    Json(input): Json<ImportHarnessFileInput>,
) -> ApiResult<(StatusCode, Json<brain::Memory>)> {
    let file_id = if input.scope == "global" {
        format!("global:{}", input.relative_path)
    } else {
        format!(
            "repo:{}:{}",
            input.repo_name.as_deref().unwrap_or(""),
            input.relative_path
        )
    };
    let authority = if input.scope == "global" {
        Authority::User
    } else {
        Authority::Project
    };
    let mut tags = input.applicability;
    if !tags.iter().any(|t| t == "harness-instruction") {
        tags.push("harness-instruction".to_owned());
    }
    let sha = harness_files::sha256_hex(input.body.as_bytes());
    let memory = brain::save(
        &state.pool,
        Uuid::new_v4(),
        None,
        RevisionInput {
            kind: KnowledgeKind::Guidance,
            title: input.title.trim().to_owned(),
            body: input.body.trim().to_owned(),
            authority,
            mandatory: input.mandatory,
            confidence: Some(1.0),
            repository: if input.scope == "repository" {
                input.repo_name.clone()
            } else {
                None
            },
            collection_id: None,
            applicability: tags,
            state: KnowledgeState::Active,
            valid_from: None,
            valid_until: None,
            change_reason: Some(format!("Imported from native harness file `{file_id}`")),
            evidence: Some(vec![EvidenceInput {
                role: EvidenceRole::Derivation,
                source: EvidenceSource::Unavailable {
                    reason: format!(
                        "Native harness instruction file {file_id} (sha256:{})",
                        &sha[..12]
                    ),
                },
            }]),
            relations: None,
        },
        &user.sub,
    )
    .await
    .map_err(brain_error)?;

    harness_files::record_link(
        &state.pool,
        &file_id,
        &input.scope,
        input.repo_name.as_deref(),
        &input.harness,
        Some(memory.revision.memory_id),
        "imported",
        &sha,
        &user.sub,
    )
    .await
    .map_err(ApiError::Internal)?;

    Ok((StatusCode::CREATED, Json(memory)))
}

#[derive(Deserialize)]
struct PublishToHarnessFileInput {
    memory_id: Uuid,
    scope: String,
    repo_name: Option<String>,
    relative_path: String,
}

async fn publish_to_harness_file(
    State(state): State<Arc<AppState>>,
    Extension(user): Extension<AuthenticatedUser>,
    Json(input): Json<PublishToHarnessFileInput>,
) -> ApiResult<Json<harness_files::WriteHarnessFileResult>> {
    let memory = brain::get(&state.pool, input.memory_id, None)
        .await
        .map_err(brain_error)?;
    let node_id = node_proxy::default_node(&state).await?;
    let list_payload = serde_json::to_value(harness_files::ListHarnessFilesRequest {
        repo: input.repo_name.clone(),
        include_content: true,
    })
    .map_err(|err| ApiError::Internal(err.into()))?;
    let raw = node_proxy::request(
        &state,
        node_id,
        NodeRequestKind::BrainHarnessFiles,
        list_payload,
    )
    .await?;
    let entries: Vec<harness_files::HarnessFileEntry> =
        serde_json::from_value(raw).map_err(|err| ApiError::Internal(err.into()))?;
    let existing_content = entries
        .into_iter()
        .find(|e| {
            e.scope == input.scope
                && e.repo_name == input.repo_name
                && e.relative_path == input.relative_path
        })
        .and_then(|e| e.content)
        .unwrap_or_default();

    let marker = format!(
        "<!-- sulion-brain:{}@{} -->",
        memory.revision.memory_id, memory.revision.revision
    );
    let section = format!(
        "\n\n{marker}\n## {}\n\n{}\n",
        memory.revision.title, memory.revision.body
    );
    let next_content = if existing_content.contains(&marker) {
        existing_content
    } else if existing_content.trim().is_empty() {
        section.trim_start().to_owned()
    } else {
        format!("{}{}", existing_content.trim_end(), section)
    };

    let write_payload = serde_json::to_value(harness_files::WriteHarnessFileRequest {
        scope: input.scope,
        repo_name: input.repo_name,
        relative_path: input.relative_path,
        content: next_content,
    })
    .map_err(|err| ApiError::Internal(err.into()))?;
    let raw_write = node_proxy::request(
        &state,
        node_id,
        NodeRequestKind::BrainHarnessFileWrite,
        write_payload,
    )
    .await?;
    let written: harness_files::WriteHarnessFileResult =
        serde_json::from_value(raw_write).map_err(|err| ApiError::Internal(err.into()))?;

    harness_files::record_link(
        &state.pool,
        &written.id,
        &written.scope,
        written.repo_name.as_deref(),
        &written.harness,
        Some(memory.revision.memory_id),
        "published",
        &written.sha256,
        &user.sub,
    )
    .await
    .map_err(ApiError::Internal)?;

    Ok(Json(written))
}
