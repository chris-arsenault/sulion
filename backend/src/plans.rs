use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::db::Pool;

pub mod attachments;
pub mod dependencies;
pub mod diagrams;
pub mod dispatch;
pub mod entries;
pub mod evidence;
pub mod model;
pub mod nodes;
pub mod patch;

pub use attachments::{
    attach, claim_node_for_worker, current_node_for_pty, detach, resolve_node_id,
};
pub use dependencies::{add_dependency, remove_dependency};
pub use dispatch::{
    dispatch_node, integrate_node, interrupt_worker, list_workers, worker_status, DispatchAction,
    DispatchCall, DispatchLink, DispatchRequest,
};
pub use entries::{add_entry, edit_entry, retire_entry, set_basis};
pub use evidence::record_evidence;
pub use model::{
    ActiveWorkerSummary, BoundaryAttribution, CreateEntryInput, CreateNodeInput, DispatchAgent,
    DispatchNodeInput, DispatchResult, EditEntryInput, EditNodeInput, EntryKind,
    IntegrateNodeInput, IntegrateResult, MoveNodeInput, NodeKind, NodeState, OpenQuestionView,
    PatchOperation, PlanActor, PlanAncestor, PlanAttachmentView, PlanBasisView, PlanDependencyView,
    PlanEntryView, PlanEventView, PlanEvidenceView, PlanNodeSummary, PlanNodeView, PlanPatchInput,
    PlanPatchResult, PlanTreeNode, PlanWorktreeView, RecordEvidenceInput, RevisionConflict,
    WorkerSessionView, WorkerStatusView,
};
pub use nodes::{
    create_node, edit_node, events, get_node, list_roots, lookup_node, move_node, open_questions,
    ready_nodes, tree,
};
pub use patch::apply_patch;

pub(crate) const MAX_TITLE_CHARS: usize = 160;
pub(crate) const MAX_NOTE_CHARS: usize = 1_000;
const MAX_ROLE_CHARS: usize = 64;

pub(crate) const NODE_COLUMNS: &str =
    "id, repo_name, parent_id, position, kind, title, body, acceptance, size, state, \
     blocked_reason, assigned_role, superseded_by, revision, owner_id, \
     created_by_pty_id, created_by_agent_session_uuid, \
     started_at, completed_at, created_at, updated_at";

#[derive(Debug, Clone, sqlx::FromRow)]
pub(crate) struct NodeRow {
    pub id: Uuid,
    pub repo_name: String,
    pub parent_id: Option<Uuid>,
    pub position: i32,
    pub kind: String,
    pub title: String,
    pub body: String,
    pub acceptance: String,
    pub size: Option<String>,
    pub state: String,
    pub blocked_reason: Option<String>,
    pub assigned_role: Option<String>,
    pub superseded_by: Option<Uuid>,
    pub revision: i64,
    #[allow(dead_code)]
    pub owner_id: Uuid,
    #[allow(dead_code)]
    pub created_by_pty_id: Option<Uuid>,
    #[allow(dead_code)]
    pub created_by_agent_session_uuid: Option<Uuid>,
    pub started_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

pub(crate) async fn read_snapshot(pool: &Pool) -> sqlx::Result<Transaction<'_, Postgres>> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await?;
    Ok(tx)
}

pub(crate) async fn lock_visible_node(
    tx: &mut Transaction<'_, Postgres>,
    node_id: Uuid,
) -> anyhow::Result<NodeRow> {
    let row: Option<NodeRow> = sqlx::query_as(&format!(
        "SELECT {NODE_COLUMNS} FROM plan_nodes \
          WHERE id = $1 AND owner_visible(owner_id, $2) \
          FOR UPDATE"
    ))
    .bind(node_id)
    .bind(crate::tenant::current())
    .fetch_optional(&mut **tx)
    .await?;
    row.ok_or_else(|| anyhow::anyhow!("plan node not found: {node_id}"))
}

pub(crate) async fn bump_node_revision(
    tx: &mut Transaction<'_, Postgres>,
    node_id: Uuid,
) -> sqlx::Result<i64> {
    sqlx::query_scalar(
        "UPDATE plan_nodes SET revision = revision + 1, updated_at = NOW() \
          WHERE id = $1 RETURNING revision",
    )
    .bind(node_id)
    .fetch_one(&mut **tx)
    .await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn insert_event(
    tx: &mut Transaction<'_, Postgres>,
    node_id: Uuid,
    event_type: &str,
    actor: &PlanActor,
    from_state: Option<&str>,
    to_state: Option<&str>,
    note: Option<&str>,
    from_title: Option<&str>,
    to_title: Option<&str>,
    node_revision: Option<i64>,
    change_detail: Option<Value>,
) -> anyhow::Result<()> {
    sqlx::query(
        "INSERT INTO plan_events ( \
             node_id, event_type, actor_kind, pty_session_id, agent_session_uuid, \
             from_state, to_state, note, from_title, to_title, node_revision, \
             change_detail, created_at \
         ) VALUES ( \
             $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, NOW() \
         )",
    )
    .bind(node_id)
    .bind(event_type)
    .bind(&actor.kind)
    .bind(actor.pty_session_id)
    .bind(actor.agent_session_uuid)
    .bind(from_state)
    .bind(to_state)
    .bind(note)
    .bind(from_title)
    .bind(to_title)
    .bind(node_revision)
    .bind(change_detail)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub(crate) fn validate_actor(actor: &PlanActor) -> anyhow::Result<()> {
    anyhow::ensure!(
        matches!(actor.kind.as_str(), "agent" | "user" | "system"),
        "invalid actor kind: {}",
        actor.kind
    );
    Ok(())
}

pub(crate) fn required_text(raw: &str, label: &str, max_chars: usize) -> anyhow::Result<String> {
    let trimmed = raw.trim();
    anyhow::ensure!(!trimmed.is_empty(), "{label} is required");
    anyhow::ensure!(
        trimmed.chars().count() <= max_chars,
        "{label} must be {max_chars} characters or fewer"
    );
    Ok(trimmed.to_string())
}

pub(crate) fn clean_note(raw: Option<&str>) -> anyhow::Result<Option<String>> {
    match raw.map(str::trim) {
        None | Some("") => Ok(None),
        Some(value) => Ok(Some(required_text(value, "note", MAX_NOTE_CHARS)?)),
    }
}

pub(crate) fn validate_optional_size(raw: Option<&str>) -> anyhow::Result<Option<String>> {
    match raw.map(str::trim) {
        None | Some("") => Ok(None),
        Some(s) => {
            let lower = s.to_ascii_lowercase();
            anyhow::ensure!(
                matches!(lower.as_str(), "s" | "m" | "l"),
                "invalid size '{s}'; expected s, m, or l"
            );
            Ok(Some(lower))
        }
    }
}

pub(crate) fn validate_optional_role(raw: Option<&str>) -> anyhow::Result<Option<String>> {
    match raw.map(str::trim) {
        None | Some("") => Ok(None),
        Some(role) => Ok(Some(required_text(role, "assigned role", MAX_ROLE_CHARS)?)),
    }
}
