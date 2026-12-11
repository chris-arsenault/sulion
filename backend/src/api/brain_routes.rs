use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::{
    routing::{get, post},
    Extension, Json, Router,
};
use serde::Deserialize;
use uuid::Uuid;

use super::routes::{ApiError, ApiResult};
use crate::auth::AuthenticatedUser;
use crate::{brain, AppState};

pub(super) fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/brain/v1/effective", post(effective))
        .route("/brain/v1/leads", get(leads))
        .route("/brain/v1/memories", get(search).post(create))
        .route("/brain/v1/memories/:id", get(current).put(revise))
        .route("/brain/v1/memories/:id/revisions", get(history))
        .route(
            "/brain/v1/memories/:id/revisions/:revision",
            get(at_revision),
        )
        .route("/brain/v1/memories/:id/related", get(related))
        .route(
            "/brain/v1/episodes",
            get(list_episodes).post(create_episode),
        )
        .route(
            "/brain/v1/episodes/:id",
            get(get_episode).patch(update_episode),
        )
        .route(
            "/brain/v1/inquiries",
            get(list_inquiries).post(open_inquiry),
        )
        .route(
            "/brain/v1/inquiries/:id",
            get(get_inquiry).patch(update_inquiry),
        )
}

#[derive(Deserialize)]
struct CreateInput {
    id: Option<Uuid>,
    #[serde(flatten)]
    memory: brain::RevisionInput,
}

#[derive(Deserialize)]
struct ReviseInput {
    expected_revision: i64,
    #[serde(flatten)]
    memory: brain::RevisionInput,
}

#[derive(Deserialize)]
struct HistoryQuery {
    before: Option<i64>,
    limit: Option<i64>,
}

#[derive(Deserialize)]
struct RelatedQuery {
    revision: Option<i64>,
}

fn brain_error(error: brain::Error) -> ApiError {
    match error {
        brain::Error::Invalid(message) => ApiError::BadRequest(message.into()),
        brain::Error::NotFound => ApiError::NotFound,
        brain::Error::Conflict => ApiError::Conflict(error.to_string()),
        brain::Error::Storage(error) => ApiError::Db(error),
    }
}

async fn create(
    State(state): State<Arc<AppState>>,
    Extension(user): Extension<AuthenticatedUser>,
    Json(input): Json<CreateInput>,
) -> ApiResult<(StatusCode, Json<brain::Memory>)> {
    let id = input.id.unwrap_or_else(Uuid::new_v4);
    let memory = brain::save(&state.pool, id, None, input.memory, &user.sub)
        .await
        .map_err(brain_error)?;
    Ok((StatusCode::CREATED, Json(memory)))
}

async fn revise(
    State(state): State<Arc<AppState>>,
    Extension(user): Extension<AuthenticatedUser>,
    Path(id): Path<Uuid>,
    Json(input): Json<ReviseInput>,
) -> ApiResult<Json<brain::Memory>> {
    brain::save(
        &state.pool,
        id,
        Some(input.expected_revision),
        input.memory,
        &user.sub,
    )
    .await
    .map(Json)
    .map_err(brain_error)
}

async fn current(
    State(state): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<brain::Memory>> {
    brain::get(&state.pool, id, None)
        .await
        .map(Json)
        .map_err(brain_error)
}

async fn at_revision(
    State(state): State<Arc<AppState>>,
    Path((id, revision)): Path<(Uuid, i64)>,
) -> ApiResult<Json<brain::Memory>> {
    brain::get(&state.pool, id, Some(revision))
        .await
        .map(Json)
        .map_err(brain_error)
}

async fn history(
    State(state): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    Query(query): Query<HistoryQuery>,
) -> ApiResult<Json<Vec<brain::Revision>>> {
    Ok(Json(
        brain::history(&state.pool, id, query.before, query.limit.unwrap_or(25)).await?,
    ))
}

async fn related(
    State(state): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    Query(query): Query<RelatedQuery>,
) -> ApiResult<Json<brain::RelatedMemories>> {
    brain::related(&state.pool, id, query.revision)
        .await
        .map(Json)
        .map_err(brain_error)
}

async fn search(
    State(state): State<Arc<AppState>>,
    Query(query): Query<brain::SearchQuery>,
) -> ApiResult<Json<Vec<brain::Revision>>> {
    Ok(Json(brain::search(&state.pool, query, None).await?))
}

async fn effective(
    State(state): State<Arc<AppState>>,
    Json(query): Json<brain::EffectiveQuery>,
) -> ApiResult<Json<brain::EffectiveKnowledge>> {
    brain::effective_knowledge(&state.pool, query)
        .await
        .map(Json)
        .map_err(brain_error)
}

async fn leads(
    State(state): State<Arc<AppState>>,
    Query(query): Query<brain::activity::LeadsQuery>,
) -> ApiResult<Json<brain::activity::ActivityLeads>> {
    brain::activity::list_leads(&state.pool, query)
        .await
        .map(Json)
        .map_err(brain_error)
}

async fn list_episodes(
    State(state): State<Arc<AppState>>,
    Query(query): Query<brain::episodes::ListEpisodesQuery>,
) -> ApiResult<Json<Vec<brain::episodes::EpisodeSummary>>> {
    brain::episodes::list(&state.pool, query)
        .await
        .map(Json)
        .map_err(brain_error)
}

async fn create_episode(
    State(state): State<Arc<AppState>>,
    Extension(user): Extension<AuthenticatedUser>,
    Json(input): Json<brain::episodes::CreateEpisodeInput>,
) -> ApiResult<(StatusCode, Json<brain::episodes::Episode>)> {
    let ep = brain::episodes::create(&state.pool, input, &user.sub, None)
        .await
        .map_err(brain_error)?;
    Ok((StatusCode::CREATED, Json(ep)))
}

async fn get_episode(
    State(state): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<brain::episodes::Episode>> {
    brain::episodes::get(&state.pool, id)
        .await
        .map(Json)
        .map_err(brain_error)
}

async fn update_episode(
    State(state): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    Json(input): Json<brain::episodes::UpdateEpisodeInput>,
) -> ApiResult<Json<brain::episodes::Episode>> {
    brain::episodes::update(&state.pool, id, input)
        .await
        .map(Json)
        .map_err(brain_error)
}

async fn list_inquiries(
    State(state): State<Arc<AppState>>,
    Query(query): Query<brain::inquiries::ListInquiriesQuery>,
) -> ApiResult<Json<Vec<brain::inquiries::InquirySummary>>> {
    brain::inquiries::list(&state.pool, query)
        .await
        .map(Json)
        .map_err(brain_error)
}

async fn open_inquiry(
    State(state): State<Arc<AppState>>,
    Extension(user): Extension<AuthenticatedUser>,
    Json(input): Json<brain::inquiries::OpenInquiryInput>,
) -> ApiResult<(StatusCode, Json<brain::inquiries::Inquiry>)> {
    let inquiry = brain::inquiries::open(&state.pool, input, &user.sub, None)
        .await
        .map_err(brain_error)?;
    Ok((StatusCode::CREATED, Json(inquiry)))
}

async fn get_inquiry(
    State(state): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<brain::inquiries::Inquiry>> {
    brain::inquiries::get(&state.pool, id)
        .await
        .map(Json)
        .map_err(brain_error)
}

async fn update_inquiry(
    State(state): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    Json(input): Json<brain::inquiries::UpdateInquiryInput>,
) -> ApiResult<Json<brain::inquiries::Inquiry>> {
    brain::inquiries::update(&state.pool, id, input)
        .await
        .map(Json)
        .map_err(brain_error)
}
