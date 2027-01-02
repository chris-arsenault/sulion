use rmcp::{
    model::{
        CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, JsonObject,
        ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
        ToolAnnotations,
    },
    service::RequestContext,
    ErrorData, RoleServer, ServerHandler,
};
use schemars::JsonSchema;
use serde::{de::DeserializeOwned, Deserialize};
use serde_json::{json, Value};
use uuid::Uuid;

mod data_sets;
mod transfers;

use crate::{
    auth::AuthenticatedUser,
    db::Pool,
    plans::{
        self, diagrams, CreateEntryInput, CreateNodeInput, EditEntryInput, EditNodeInput,
        MoveNodeInput, NodeKind, NodeState, PatchOperation, PlanActor, PlanNodeView,
        PlanPatchInput, RecordEvidenceInput,
    },
};

pub(super) struct PlanTools {
    state: std::sync::Arc<crate::AppState>,
    pool: Pool,
    browser_url: reqwest::Url,
}

#[derive(Deserialize, JsonSchema)]
struct Empty {}

#[derive(Deserialize, JsonSchema)]
struct RepoDiagrams {
    repo: String,
}

#[derive(Deserialize, JsonSchema)]
struct RegisterDiagram {
    repo: String,
    /// Durable workspace UUID returned by Arconis save_workspace or open_workspace.
    workspace_id: Uuid,
    /// Ordinary Arconis room ID returned with the workspace.
    room_id: String,
    title: String,
}

#[derive(Deserialize, JsonSchema)]
struct AttachDiagram {
    node_id: Uuid,
    workspace_id: Uuid,
    /// Optional Arconis canvas object ID; omit or leave empty to attach the whole diagram.
    #[serde(default)]
    object_id: String,
}

#[derive(Deserialize, JsonSchema)]
struct DetachDiagram {
    node_id: Uuid,
    workspace_id: Uuid,
    /// Optional Arconis canvas object ID; omit to detach all links for this workspace from the node.
    #[serde(default)]
    object_id: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
struct ListPlanRoots {
    /// Optional repository filter. Omit to list open roots across all repositories.
    #[serde(default)]
    repo: Option<String>,
    #[serde(default)]
    include_closed: bool,
}

#[derive(Deserialize, JsonSchema)]
struct GetPlanTree {
    repo: String,
    /// Optional root/subtree node UUID. Omit to return the whole repository tree.
    #[serde(default)]
    root_id: Option<Uuid>,
    #[serde(default)]
    include_closed: bool,
}

#[derive(Deserialize, JsonSchema)]
struct ReadPlanNode {
    /// Node UUID, unique hex prefix, `#N` root index, or exact node title.
    #[serde(alias = "node_id")]
    node: String,
    /// Repository containing the node. Supply it when resolving by title or `#N`.
    #[serde(default)]
    repo: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
struct RepoSubtreeFilter {
    repo: String,
    /// Optional root/subtree node UUID.
    #[serde(default)]
    root_id: Option<Uuid>,
}

#[derive(Deserialize, JsonSchema)]
struct CreatePlanNode {
    repo: String,
    /// Parent node UUID. Omit to create a top-level root node.
    #[serde(default)]
    parent_id: Option<Uuid>,
    /// Node kind: capability (living product area) or task (executable work item). Defaults to task.
    #[serde(default)]
    kind: NodeKind,
    title: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    acceptance: String,
    /// Optional size estimate: s, m, or l.
    #[serde(default)]
    size: Option<String>,
    #[serde(default)]
    state: Option<NodeState>,
    #[serde(default)]
    assigned_role: Option<String>,
    #[serde(default)]
    note: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
struct EditPlanNode {
    node_id: Uuid,
    #[serde(flatten)]
    input: EditNodeInput,
}

#[derive(Deserialize, JsonSchema)]
struct MovePlanNode {
    node_id: Uuid,
    #[serde(flatten)]
    input: MoveNodeInput,
}

#[derive(Deserialize, JsonSchema)]
struct DependencyLink {
    node_id: Uuid,
    depends_on_id: Uuid,
}

#[derive(Deserialize, JsonSchema)]
struct AddPlanEntry {
    node_id: Uuid,
    #[serde(flatten)]
    input: CreateEntryInput,
}

#[derive(Deserialize, JsonSchema)]
struct EditPlanEntry {
    entry_id: Uuid,
    #[serde(flatten)]
    input: EditEntryInput,
}

#[derive(Deserialize, JsonSchema)]
struct RetirePlanEntry {
    entry_id: Uuid,
    #[serde(default)]
    superseded_by: Option<Uuid>,
}

#[derive(Deserialize, JsonSchema)]
struct SetPlanBasis {
    node_id: Uuid,
    entry_ids: Vec<Uuid>,
}

#[derive(Deserialize, JsonSchema)]
struct RecordPlanEvidence {
    node_id: Uuid,
    #[serde(flatten)]
    input: RecordEvidenceInput,
}

#[derive(Deserialize, JsonSchema)]
struct PatchPlan {
    repo: String,
    #[serde(default)]
    reason: Option<String>,
    operations: Vec<PatchOperation>,
}

#[derive(Deserialize, JsonSchema)]
struct PlanHistory {
    node_id: Uuid,
    /// Return events with node_revision strictly greater than this revision.
    #[serde(default)]
    after_revision: Option<i64>,
}

impl PlanTools {
    pub(super) fn new(state: std::sync::Arc<crate::AppState>, browser_url: reqwest::Url) -> Self {
        Self {
            pool: state.pool.clone(),
            state,
            browser_url,
        }
    }

    async fn call(&self, request: CallToolRequestParams, subject: &str) -> anyhow::Result<Value> {
        let actor = PlanActor::user();
        let name = request.name.as_ref();
        match name {
            "list_data_sets"
            | "define_data_set"
            | "delete_data_set"
            | "fill_data_set_items"
            | "read_data_set"
            | "import_data_set"
            | "export_data_set" => data_sets::call(&self.state, name, request.arguments).await,
            "begin_file_upload" | "complete_file_upload" | "upload_file" => {
                transfers::call(&self.state, name, request.arguments, subject).await
            }
            "list_repositories"
            | "list_repo_arconis_diagrams"
            | "register_arconis_diagram"
            | "attach_arconis_diagram"
            | "detach_arconis_diagram" => self.call_aux_tool(name, request.arguments, &actor).await,
            "list_plan_roots"
            | "get_plan_tree"
            | "read_plan_node"
            | "list_ready_nodes"
            | "list_open_questions"
            | "plan_history" => self.call_plan_read_tool(name, request.arguments).await,
            "create_plan_node"
            | "edit_plan_node"
            | "move_plan_node"
            | "add_plan_dependency"
            | "remove_plan_dependency"
            | "add_plan_entry"
            | "edit_plan_entry"
            | "retire_plan_entry"
            | "set_plan_basis"
            | "record_plan_evidence"
            | "patch_plan" => {
                self.call_plan_write_tool(name, request.arguments, &actor)
                    .await
            }
            _ => anyhow::bail!("unknown tool: {}", request.name),
        }
    }

    async fn call_aux_tool(
        &self,
        name: &str,
        args: Option<JsonObject>,
        actor: &PlanActor,
    ) -> anyhow::Result<Value> {
        match name {
            "list_repositories" => {
                let repositories: Vec<String> = sqlx::query_scalar(
                    "SELECT repo_name FROM repo_runtime_state WHERE exists = TRUE \
                     UNION SELECT repo_name FROM plan_nodes \
                     UNION SELECT repo_name FROM repo_arconis_diagrams ORDER BY repo_name",
                )
                .fetch_all(&self.pool)
                .await?;
                Ok(json!({ "repositories": repositories }))
            }
            "list_repo_arconis_diagrams" => {
                let args: RepoDiagrams = arguments(args)?;
                let diagrams = diagrams::list_repo(&self.pool, &args.repo).await?;
                Ok(json!({
                    "diagrams": diagrams
                        .iter()
                        .map(diagrams::Diagram::result)
                        .collect::<Vec<_>>()
                }))
            }
            "register_arconis_diagram" => {
                let args: RegisterDiagram = arguments(args)?;
                let diagram = diagrams::register(
                    &self.pool,
                    &args.repo,
                    args.workspace_id,
                    &args.room_id,
                    &args.title,
                )
                .await?;
                Ok(json!({ "diagram": diagram.result() }))
            }
            "attach_arconis_diagram" => {
                let args: AttachDiagram = arguments(args)?;
                let node = diagrams::attach_to_node(
                    &self.pool,
                    args.node_id,
                    args.workspace_id,
                    &args.object_id,
                    actor,
                )
                .await?;
                Ok(json!({ "node": self.node_result(node) }))
            }
            "detach_arconis_diagram" => {
                let args: DetachDiagram = arguments(args)?;
                let node = diagrams::detach_from_node(
                    &self.pool,
                    args.node_id,
                    args.workspace_id,
                    args.object_id.as_deref(),
                    actor,
                )
                .await?;
                Ok(json!({ "node": self.node_result(node) }))
            }
            _ => anyhow::bail!("unknown tool: {name}"),
        }
    }

    async fn call_plan_read_tool(
        &self,
        name: &str,
        args: Option<JsonObject>,
    ) -> anyhow::Result<Value> {
        match name {
            "list_plan_roots" => {
                let args: ListPlanRoots = arguments(args)?;
                if let Some(repo) = args.repo.as_deref() {
                    anyhow::ensure!(
                        crate::workspace::is_valid_repo_name(repo),
                        "invalid repo name"
                    );
                }
                let roots =
                    plans::list_roots(&self.pool, args.repo.as_deref(), args.include_closed)
                        .await?;
                Ok(json!({ "roots": roots }))
            }
            "get_plan_tree" => {
                let args: GetPlanTree = arguments(args)?;
                anyhow::ensure!(
                    crate::workspace::is_valid_repo_name(&args.repo),
                    "invalid repo name"
                );
                let nodes =
                    plans::tree(&self.pool, &args.repo, args.root_id, args.include_closed).await?;
                Ok(json!({ "nodes": nodes }))
            }
            "read_plan_node" => {
                let args: ReadPlanNode = arguments(args)?;
                if let Some(repo) = args.repo.as_deref() {
                    anyhow::ensure!(
                        crate::workspace::is_valid_repo_name(repo),
                        "invalid repo name"
                    );
                }
                let node_id =
                    plans::lookup_node(&self.pool, args.repo.as_deref(), &args.node).await?;
                let node = plans::get_node(&self.pool, node_id).await?;
                Ok(json!({ "node": self.node_result(node) }))
            }
            "list_ready_nodes" => {
                let args: RepoSubtreeFilter = arguments(args)?;
                anyhow::ensure!(
                    crate::workspace::is_valid_repo_name(&args.repo),
                    "invalid repo name"
                );
                let nodes = plans::ready_nodes(&self.pool, &args.repo, args.root_id).await?;
                Ok(json!({ "nodes": nodes }))
            }
            "list_open_questions" => {
                let args: RepoSubtreeFilter = arguments(args)?;
                anyhow::ensure!(
                    crate::workspace::is_valid_repo_name(&args.repo),
                    "invalid repo name"
                );
                let questions = plans::open_questions(&self.pool, &args.repo, args.root_id).await?;
                Ok(json!({ "questions": questions }))
            }
            "plan_history" => {
                let args: PlanHistory = arguments(args)?;
                plans::get_node(&self.pool, args.node_id).await?;
                let events = plans::events(&self.pool, args.node_id).await?;
                let filtered: Vec<Value> = events
                    .into_iter()
                    .filter(|event| {
                        args.after_revision.is_none_or(|rev| {
                            event.node_revision.is_some_and(|current| current > rev)
                        })
                    })
                    .map(|event| {
                        let mut value = json!(event);
                        if let Some(obj) = value.as_object_mut() {
                            obj.remove("pty_session_id");
                            obj.remove("agent_session_uuid");
                        }
                        value
                    })
                    .collect();
                Ok(json!({ "events": filtered }))
            }
            _ => anyhow::bail!("unknown tool: {name}"),
        }
    }

    async fn call_plan_write_tool(
        &self,
        name: &str,
        args: Option<JsonObject>,
        actor: &PlanActor,
    ) -> anyhow::Result<Value> {
        match name {
            "create_plan_node" => {
                let args: CreatePlanNode = arguments(args)?;
                anyhow::ensure!(
                    crate::workspace::is_valid_repo_name(&args.repo),
                    "invalid repo name"
                );
                let node = plans::create_node(
                    &self.pool,
                    CreateNodeInput {
                        repo_name: args.repo,
                        parent_id: args.parent_id,
                        kind: args.kind,
                        title: args.title,
                        body: args.body,
                        acceptance: args.acceptance,
                        size: args.size,
                        state: args.state,
                        assigned_role: args.assigned_role,
                        attach_current_pty: false,
                        note: args.note,
                    },
                    actor,
                )
                .await?;
                Ok(json!({ "node": self.node_result(node) }))
            }
            "edit_plan_node" => {
                let args: EditPlanNode = arguments(args)?;
                let node = plans::edit_node(&self.pool, args.node_id, args.input, actor).await?;
                Ok(json!({ "node": self.node_result(node) }))
            }
            "move_plan_node" => {
                let args: MovePlanNode = arguments(args)?;
                let node = plans::move_node(&self.pool, args.node_id, args.input, actor).await?;
                Ok(json!({ "node": self.node_result(node) }))
            }
            "add_plan_dependency" => {
                let args: DependencyLink = arguments(args)?;
                let node =
                    plans::add_dependency(&self.pool, args.node_id, args.depends_on_id, actor)
                        .await?;
                Ok(json!({ "node": self.node_result(node) }))
            }
            "remove_plan_dependency" => {
                let args: DependencyLink = arguments(args)?;
                let node =
                    plans::remove_dependency(&self.pool, args.node_id, args.depends_on_id, actor)
                        .await?;
                Ok(json!({ "node": self.node_result(node) }))
            }
            "add_plan_entry" => {
                let args: AddPlanEntry = arguments(args)?;
                let entry = plans::add_entry(&self.pool, args.node_id, args.input, actor).await?;
                Ok(json!({ "entry": entry }))
            }
            "edit_plan_entry" => {
                let args: EditPlanEntry = arguments(args)?;
                let entry = plans::edit_entry(&self.pool, args.entry_id, args.input, actor).await?;
                Ok(json!({ "entry": entry }))
            }
            "retire_plan_entry" => {
                let args: RetirePlanEntry = arguments(args)?;
                let entry =
                    plans::retire_entry(&self.pool, args.entry_id, args.superseded_by, actor)
                        .await?;
                Ok(json!({ "entry": entry }))
            }
            "set_plan_basis" => {
                let args: SetPlanBasis = arguments(args)?;
                let node =
                    plans::set_basis(&self.pool, args.node_id, args.entry_ids, actor).await?;
                Ok(json!({ "node": self.node_result(node) }))
            }
            "record_plan_evidence" => {
                let args: RecordPlanEvidence = arguments(args)?;
                let evidence =
                    plans::record_evidence(&self.pool, args.node_id, args.input, actor).await?;
                Ok(json!({ "evidence": evidence }))
            }
            "patch_plan" => {
                let args: PatchPlan = arguments(args)?;
                anyhow::ensure!(
                    crate::workspace::is_valid_repo_name(&args.repo),
                    "invalid repo name"
                );
                let result = plans::apply_patch(
                    &self.pool,
                    &args.repo,
                    PlanPatchInput {
                        reason: args.reason,
                        operations: args.operations,
                    },
                    actor,
                )
                .await?;
                let nodes: Vec<Value> = result
                    .nodes
                    .into_iter()
                    .map(|node| self.node_result(node))
                    .collect();
                Ok(json!({
                    "applied": result.applied,
                    "created_node_ids": result.created_node_ids,
                    "touched_node_ids": result.touched_node_ids,
                    "nodes": nodes,
                }))
            }
            _ => anyhow::bail!("unknown tool: {name}"),
        }
    }

    fn node_result(&self, node: PlanNodeView) -> Value {
        let mut value = json!(node);
        trim_attachment_data(&mut value);
        diagrams::add_node_urls(&mut value, &self.browser_url);
        value
    }
}

impl ServerHandler for PlanTools {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_instructions(
                "Explore repository plan trees with list_plan_roots and get_plan_tree. Inspect any node with read_plan_node (including inherited ancestor guidance, entries, basis staleness, dependencies, evidence, and children). Use patch_plan when multiple edits must commit atomically. For Arconis diagrams, list or register repo diagrams and attach them to plan nodes. For inventories, use list_data_sets or define_data_set in the owning checkout, then fill_data_set_items by key. Use upload_file for a chat attachment, or begin_file_upload and complete_file_upload for a client that can PUT bytes.",
            )
    }

    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        let mut tools = vec![tool::<Empty>(
            "list_repositories",
            "List Sulion repositories and repositories with saved plan nodes or registered diagrams.",
            true,
            false,
        )];
        tools.extend(plan_tools());
        tools.extend(aux_tools());
        Ok(ListToolsResult::with_all_items(tools))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let user = context
            .extensions
            .get::<axum::http::request::Parts>()
            .and_then(|parts| parts.extensions.get::<AuthenticatedUser>())
            .ok_or_else(|| ErrorData::invalid_request("missing authenticated user", None))?;
        let result = match self.call(request, &user.sub).await {
            Ok(value) => CallToolResult::structured(value),
            Err(error) if error.downcast_ref::<sqlx::Error>().is_some() => {
                tracing::error!(%error, "MCP plan operation failed");
                CallToolResult::error(vec![ContentBlock::text("Plan storage is unavailable")])
            }
            Err(error) => CallToolResult::error(vec![ContentBlock::text(error.to_string())]),
        };
        Ok(result.into())
    }
}

fn plan_tools() -> Vec<Tool> {
    vec![
        tool::<ListPlanRoots>(
            "list_plan_roots",
            "List root plan nodes (optionally filtered by repository), with subtree leaf rollups and open question counts.",
            true,
            false,
        ),
        tool::<GetPlanTree>(
            "get_plan_tree",
            "Return the flattened depth-ordered plan tree for a repository or a specific root subtree.",
            true,
            false,
        ),
        tool::<ReadPlanNode>(
            "read_plan_node",
            "Read a plan node in full, including ancestors, inherited guidance entries, basis staleness, dependencies, evidence, diagrams, and direct children.",
            true,
            false,
        ),
        tool::<RepoSubtreeFilter>(
            "list_ready_nodes",
            "List dispatchable ready leaf nodes whose dependencies are done and that have no open blocking questions.",
            true,
            false,
        ),
        tool::<RepoSubtreeFilter>(
            "list_open_questions",
            "List unanswered open questions across a repository or subtree, ordered with blocking questions first.",
            true,
            false,
        ),
        tool::<CreatePlanNode>(
            "create_plan_node",
            "Create a new root or child plan node in a repository. Pass kind='capability' for living product areas (states: draft, active, canceled) or omit/use kind='task' for executable work slices.",
            false,
            false,
        ),
        tool::<EditPlanNode>(
            "edit_plan_node",
            "Edit fields on a plan node (kind, title, body, acceptance, size, state, blocked_reason, assigned_role, superseded_by) with optional optimistic revision check.",
            false,
            false,
        ),
        tool::<MovePlanNode>(
            "move_plan_node",
            "Reparent or reorder a plan node within its repository (checks for cycles).",
            false,
            false,
        ),
        tool::<DependencyLink>(
            "add_plan_dependency",
            "Add a cross-tree dependency edge so node_id depends on depends_on_id (rejects cycles).",
            false,
            false,
        ),
        tool::<DependencyLink>(
            "remove_plan_dependency",
            "Remove a dependency edge between two plan nodes.",
            false,
            true,
        ),
        tool::<AddPlanEntry>(
            "add_plan_entry",
            "Add a typed guidance entry (requirement, boundary, decision, question, assumption) to a plan node.",
            false,
            false,
        ),
        tool::<EditPlanEntry>(
            "edit_plan_entry",
            "Edit an active plan entry, answer a question with a decision, or reopen an answered question.",
            false,
            false,
        ),
        tool::<RetirePlanEntry>(
            "retire_plan_entry",
            "Retire a plan entry and optionally link a superseding entry.",
            false,
            true,
        ),
        tool::<SetPlanBasis>(
            "set_plan_basis",
            "Replace the basis entry links for a plan node, recording each entry's current revision for staleness tracking.",
            false,
            false,
        ),
        tool::<RecordPlanEvidence>(
            "record_plan_evidence",
            "Record a verification observation and optional reference against a plan node's current revision and ancestor revisions.",
            false,
            false,
        ),
        tool::<PatchPlan>(
            "patch_plan",
            "Apply a batch of plan mutations atomically in a single transaction. Supports temp_id and parent_ref for creating subtrees in one call.",
            false,
            true,
        ),
        tool::<PlanHistory>(
            "plan_history",
            "Read audit events for a plan node, optionally filtered to revisions after after_revision.",
            true,
            false,
        ),
    ]
}

fn aux_tools() -> Vec<Tool> {
    let mut tools = vec![
        tool::<RepoDiagrams>(
            "list_repo_arconis_diagrams",
            "Find reusable Arconis diagrams registered in a repository.",
            true,
            false,
        ),
        tool::<RegisterDiagram>(
            "register_arconis_diagram",
            "Register an Arconis diagram with the workspace and room IDs returned by save_workspace. Re-registering the same workspace and room updates its title.",
            false,
            false,
        ),
        tool::<AttachDiagram>(
            "attach_arconis_diagram",
            "Attach a registered Arconis diagram (and optional canvas object ID) to a plan node.",
            false,
            false,
        ),
        tool::<DetachDiagram>(
            "detach_arconis_diagram",
            "Detach an Arconis diagram (or one canvas object link) from a plan node. The repo registration remains available.",
            false,
            true,
        ),
    ];
    tools.extend(data_sets::tools());
    tools.extend(transfers::tools());
    tools
}

fn tool<T: JsonSchema>(
    name: &'static str,
    description: &'static str,
    read_only: bool,
    destructive: bool,
) -> Tool {
    let schema = schemars::schema_for!(T).to_value();
    Tool::new(
        name,
        description,
        schema.as_object().cloned().expect("object tool schema"),
    )
    .with_annotations(
        ToolAnnotations::with_title(name.replace('_', " "))
            .read_only(read_only)
            .destructive(destructive),
    )
}

fn arguments<T: DeserializeOwned>(arguments: Option<JsonObject>) -> anyhow::Result<T> {
    Ok(serde_json::from_value(Value::Object(
        arguments.unwrap_or_default(),
    ))?)
}

fn trim_attachment_data(value: &mut Value) {
    if let Some(values) = value.as_object_mut() {
        values.remove("attachments");
    }
}
