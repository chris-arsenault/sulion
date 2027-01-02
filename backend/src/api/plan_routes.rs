use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use serde::Deserialize;
use serde_json::Value;
use uuid::Uuid;

use super::routes::{validate_repo_name, ApiError, ApiResult};
use crate::plans::dispatch::{self, DispatchLink};
use crate::plans::{
    self, CreateEntryInput, CreateNodeInput, DispatchAgent, DispatchNodeInput, DispatchResult,
    EditEntryInput, EditNodeInput, IntegrateNodeInput, IntegrateResult, MoveNodeInput, NodeKind,
    NodeState, OpenQuestionView, PlanActor, PlanEntryView, PlanEventView, PlanEvidenceView,
    PlanNodeSummary, PlanNodeView, PlanPatchInput, PlanPatchResult, PlanTreeNode,
    RecordEvidenceInput, RevisionConflict, WorkerSessionView, WorkerStatusView,
};
use crate::AppState;

#[derive(Debug, Deserialize)]
pub(super) struct ListNodesQuery {
    #[serde(default)]
    include_closed: bool,
}

#[derive(Debug, Deserialize)]
pub(super) struct TreeQuery {
    #[serde(default)]
    root_id: Option<Uuid>,
    #[serde(default)]
    include_closed: bool,
}

#[derive(Debug, Deserialize)]
pub(super) struct RootFilterQuery {
    #[serde(default)]
    root_id: Option<Uuid>,
}

#[derive(Debug, Deserialize)]
pub(super) struct CreateRepoNodeRequest {
    #[serde(default)]
    parent_id: Option<Uuid>,
    #[serde(default)]
    kind: NodeKind,
    title: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    acceptance: String,
    #[serde(default)]
    size: Option<String>,
    #[serde(default)]
    state: Option<NodeState>,
    #[serde(default)]
    assigned_role: Option<String>,
    #[serde(default)]
    note: Option<String>,
    #[serde(default)]
    attach_pty_id: Option<Uuid>,
}

#[derive(Debug, Deserialize)]
pub(super) struct AddDependencyRequest {
    depends_on_id: Uuid,
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct RetireEntryRequest {
    #[serde(default)]
    superseded_by: Option<Uuid>,
}

#[derive(Debug, Deserialize)]
pub(super) struct SetBasisRequest {
    entry_ids: Vec<Uuid>,
}

#[derive(Debug, Deserialize)]
pub(super) struct AttachNodeRequest {
    pty_session_id: Uuid,
}

#[derive(Debug, Deserialize)]
pub(super) struct DispatchNodeRequest {
    agent: DispatchAgent,
    #[serde(default)]
    role: Option<String>,
    #[serde(default)]
    instructions: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct IntegrateNodeRequest {
    #[serde(default)]
    note: Option<String>,
}

pub(super) async fn list_repo_nodes(
    State(state): State<Arc<AppState>>,
    Path(repo_name): Path<String>,
    Query(query): Query<ListNodesQuery>,
) -> ApiResult<Json<Vec<PlanNodeSummary>>> {
    validate_repo_name(&repo_name)?;
    let nodes = plans::list_roots(&state.pool, Some(&repo_name), query.include_closed)
        .await
        .map_err(plan_api_error)?;
    Ok(Json(nodes))
}

pub(super) async fn create_repo_node(
    State(state): State<Arc<AppState>>,
    Path(repo_name): Path<String>,
    Json(request): Json<CreateRepoNodeRequest>,
) -> ApiResult<(StatusCode, Json<PlanNodeView>)> {
    validate_repo_name(&repo_name)?;
    let actor = PlanActor::user();
    let node = plans::create_node(
        &state.pool,
        CreateNodeInput {
            repo_name,
            parent_id: request.parent_id,
            kind: request.kind,
            title: request.title,
            body: request.body,
            acceptance: request.acceptance,
            size: request.size,
            state: request.state,
            assigned_role: request.assigned_role,
            attach_current_pty: false,
            note: request.note,
        },
        &actor,
    )
    .await
    .map_err(plan_api_error)?;
    let node = if let Some(pty_session_id) = request.attach_pty_id {
        plans::attach(&state.pool, node.id, pty_session_id, &actor)
            .await
            .map_err(plan_api_error)?
    } else {
        node
    };
    Ok((StatusCode::CREATED, Json(node)))
}

pub(super) async fn repo_node_tree(
    State(state): State<Arc<AppState>>,
    Path(repo_name): Path<String>,
    Query(query): Query<TreeQuery>,
) -> ApiResult<Json<Vec<PlanTreeNode>>> {
    validate_repo_name(&repo_name)?;
    plans::tree(&state.pool, &repo_name, query.root_id, query.include_closed)
        .await
        .map(Json)
        .map_err(plan_api_error)
}

pub(super) async fn repo_ready_nodes(
    State(state): State<Arc<AppState>>,
    Path(repo_name): Path<String>,
    Query(query): Query<RootFilterQuery>,
) -> ApiResult<Json<Vec<PlanNodeSummary>>> {
    validate_repo_name(&repo_name)?;
    plans::ready_nodes(&state.pool, &repo_name, query.root_id)
        .await
        .map(Json)
        .map_err(plan_api_error)
}

pub(super) async fn repo_open_questions(
    State(state): State<Arc<AppState>>,
    Path(repo_name): Path<String>,
    Query(query): Query<RootFilterQuery>,
) -> ApiResult<Json<Vec<OpenQuestionView>>> {
    validate_repo_name(&repo_name)?;
    plans::open_questions(&state.pool, &repo_name, query.root_id)
        .await
        .map(Json)
        .map_err(plan_api_error)
}

pub(super) async fn repo_workers(
    State(state): State<Arc<AppState>>,
    Path(repo_name): Path<String>,
    Query(query): Query<RootFilterQuery>,
) -> ApiResult<Json<Vec<WorkerSessionView>>> {
    validate_repo_name(&repo_name)?;
    dispatch::list_workers(&state.pool, &repo_name, query.root_id)
        .await
        .map(Json)
        .map_err(plan_api_error)
}

pub(super) async fn apply_repo_patch(
    State(state): State<Arc<AppState>>,
    Path(repo_name): Path<String>,
    Json(request): Json<PlanPatchInput>,
) -> ApiResult<Json<PlanPatchResult>> {
    validate_repo_name(&repo_name)?;
    plans::apply_patch(&state.pool, &repo_name, request, &PlanActor::user())
        .await
        .map(Json)
        .map_err(plan_api_error)
}

pub(super) async fn get_node(
    State(state): State<Arc<AppState>>,
    Path(node_id): Path<Uuid>,
) -> ApiResult<Json<PlanNodeView>> {
    plans::get_node(&state.pool, node_id)
        .await
        .map(Json)
        .map_err(plan_api_error)
}

pub(super) async fn edit_node(
    State(state): State<Arc<AppState>>,
    Path(node_id): Path<Uuid>,
    Json(request): Json<EditNodeInput>,
) -> ApiResult<Json<PlanNodeView>> {
    plans::edit_node(&state.pool, node_id, request, &PlanActor::user())
        .await
        .map(Json)
        .map_err(plan_api_error)
}

pub(super) async fn move_node(
    State(state): State<Arc<AppState>>,
    Path(node_id): Path<Uuid>,
    Json(request): Json<MoveNodeInput>,
) -> ApiResult<Json<PlanNodeView>> {
    plans::move_node(&state.pool, node_id, request, &PlanActor::user())
        .await
        .map(Json)
        .map_err(plan_api_error)
}

pub(super) async fn add_dependency(
    State(state): State<Arc<AppState>>,
    Path(node_id): Path<Uuid>,
    Json(request): Json<AddDependencyRequest>,
) -> ApiResult<Json<PlanNodeView>> {
    plans::add_dependency(
        &state.pool,
        node_id,
        request.depends_on_id,
        &PlanActor::user(),
    )
    .await
    .map(Json)
    .map_err(plan_api_error)
}

pub(super) async fn remove_dependency(
    State(state): State<Arc<AppState>>,
    Path((node_id, dep_id)): Path<(Uuid, Uuid)>,
) -> ApiResult<Json<PlanNodeView>> {
    plans::remove_dependency(&state.pool, node_id, dep_id, &PlanActor::user())
        .await
        .map(Json)
        .map_err(plan_api_error)
}

pub(super) async fn add_entry(
    State(state): State<Arc<AppState>>,
    Path(node_id): Path<Uuid>,
    Json(request): Json<CreateEntryInput>,
) -> ApiResult<(StatusCode, Json<PlanEntryView>)> {
    let entry = plans::add_entry(&state.pool, node_id, request, &PlanActor::user())
        .await
        .map_err(plan_api_error)?;
    Ok((StatusCode::CREATED, Json(entry)))
}

pub(super) async fn edit_entry(
    State(state): State<Arc<AppState>>,
    Path(entry_id): Path<Uuid>,
    Json(request): Json<EditEntryInput>,
) -> ApiResult<Json<PlanEntryView>> {
    plans::edit_entry(&state.pool, entry_id, request, &PlanActor::user())
        .await
        .map(Json)
        .map_err(plan_api_error)
}

pub(super) async fn retire_entry(
    State(state): State<Arc<AppState>>,
    Path(entry_id): Path<Uuid>,
    body: Option<Json<RetireEntryRequest>>,
) -> ApiResult<Json<PlanEntryView>> {
    let superseded_by = body.and_then(|Json(req)| req.superseded_by);
    plans::retire_entry(&state.pool, entry_id, superseded_by, &PlanActor::user())
        .await
        .map(Json)
        .map_err(plan_api_error)
}

pub(super) async fn set_basis(
    State(state): State<Arc<AppState>>,
    Path(node_id): Path<Uuid>,
    Json(request): Json<SetBasisRequest>,
) -> ApiResult<Json<PlanNodeView>> {
    plans::set_basis(&state.pool, node_id, request.entry_ids, &PlanActor::user())
        .await
        .map(Json)
        .map_err(plan_api_error)
}

pub(super) async fn record_evidence(
    State(state): State<Arc<AppState>>,
    Path(node_id): Path<Uuid>,
    Json(request): Json<RecordEvidenceInput>,
) -> ApiResult<(StatusCode, Json<PlanEvidenceView>)> {
    let evidence = plans::record_evidence(&state.pool, node_id, request, &PlanActor::user())
        .await
        .map_err(plan_api_error)?;
    Ok((StatusCode::CREATED, Json(evidence)))
}

pub(super) async fn attach_node(
    State(state): State<Arc<AppState>>,
    Path(node_id): Path<Uuid>,
    Json(request): Json<AttachNodeRequest>,
) -> ApiResult<Json<PlanNodeView>> {
    plans::attach(
        &state.pool,
        node_id,
        request.pty_session_id,
        &PlanActor::user(),
    )
    .await
    .map(Json)
    .map_err(plan_api_error)
}

pub(super) async fn detach_node(
    State(state): State<Arc<AppState>>,
    Path((node_id, pty_id)): Path<(Uuid, Uuid)>,
) -> ApiResult<Json<PlanNodeView>> {
    plans::detach(&state.pool, Some(node_id), pty_id, &PlanActor::user())
        .await
        .map(Json)
        .map_err(plan_api_error)
}

pub(super) async fn node_events(
    State(state): State<Arc<AppState>>,
    Path(node_id): Path<Uuid>,
) -> ApiResult<Json<Vec<PlanEventView>>> {
    plans::events(&state.pool, node_id)
        .await
        .map(Json)
        .map_err(plan_api_error)
}

pub(super) async fn dispatch_node(
    State(state): State<Arc<AppState>>,
    Path(node_id): Path<Uuid>,
    Json(request): Json<DispatchNodeRequest>,
) -> ApiResult<Json<DispatchResult>> {
    let node = plans::get_node(&state.pool, node_id)
        .await
        .map_err(plan_api_error)?;
    let link = DispatchLink::Local(state.node_control.clone());
    dispatch::dispatch_node(
        &state.pool,
        &link,
        &node.repo_name,
        DispatchNodeInput {
            node_id,
            agent: request.agent,
            role: request.role,
            instructions: request.instructions,
        },
        &PlanActor::user(),
    )
    .await
    .map(Json)
    .map_err(plan_api_error)
}

pub(super) async fn integrate_node(
    State(state): State<Arc<AppState>>,
    Path(node_id): Path<Uuid>,
    body: Option<Json<IntegrateNodeRequest>>,
) -> ApiResult<Json<IntegrateResult>> {
    let node = plans::get_node(&state.pool, node_id)
        .await
        .map_err(plan_api_error)?;
    let note = body.and_then(|Json(req)| req.note);
    let link = DispatchLink::Local(state.node_control.clone());
    dispatch::integrate_node(
        &state.pool,
        &link,
        &node.repo_name,
        IntegrateNodeInput { node_id, note },
        &PlanActor::user(),
    )
    .await
    .map(Json)
    .map_err(plan_api_error)
}

pub(super) async fn worker_status(
    State(state): State<Arc<AppState>>,
    Path(pty_id): Path<Uuid>,
) -> ApiResult<Json<WorkerStatusView>> {
    dispatch::worker_status(&state.pool, pty_id)
        .await
        .map(Json)
        .map_err(plan_api_error)
}

pub(super) async fn interrupt_worker(
    State(state): State<Arc<AppState>>,
    Path(pty_id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let status = dispatch::worker_status(&state.pool, pty_id)
        .await
        .map_err(plan_api_error)?;
    let link = DispatchLink::Local(state.node_control.clone());
    dispatch::interrupt_worker(
        &state.pool,
        &link,
        pty_id,
        &PlanActor::user(),
        &status.session.repo,
    )
    .await
    .map(Json)
    .map_err(plan_api_error)
}

fn plan_api_error(error: anyhow::Error) -> ApiError {
    if error.downcast_ref::<RevisionConflict>().is_some() {
        return ApiError::Conflict(error.to_string());
    }
    let error = match error.downcast::<crate::node_protocol::NodeProtocolError>() {
        Ok(proto_err) => return super::node_proxy::map_error(proto_err),
        Err(error) => error,
    };
    if error.downcast_ref::<sqlx::Error>().is_some() {
        return ApiError::Internal(error);
    }
    let message = error.to_string();
    if message.starts_with("plan node not found")
        || message.starts_with("plan entry not found")
        || message.starts_with("worker session not found")
    {
        ApiError::NotFound
    } else {
        ApiError::BadRequest(message)
    }
}
