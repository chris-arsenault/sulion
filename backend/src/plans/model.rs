use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::db::Pool;

use super::diagrams::NodeDiagramView;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    Capability,
    #[default]
    Task,
}

impl NodeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Capability => "capability",
            Self::Task => "task",
        }
    }

    pub fn parse(raw: &str) -> anyhow::Result<Self> {
        match raw.trim() {
            "capability" => Ok(Self::Capability),
            "task" => Ok(Self::Task),
            other => {
                anyhow::bail!("invalid node kind '{other}'; expected one of: capability, task")
            }
        }
    }
}

impl fmt::Display for NodeKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for NodeKind {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NodeState {
    Draft,
    Active,
    Ready,
    InProgress,
    Blocked,
    Done,
    Canceled,
}

impl NodeState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Draft => "draft",
            Self::Active => "active",
            Self::Ready => "ready",
            Self::InProgress => "in_progress",
            Self::Blocked => "blocked",
            Self::Done => "done",
            Self::Canceled => "canceled",
        }
    }

    pub fn parse(raw: &str) -> anyhow::Result<Self> {
        match raw.trim() {
            "draft" => Ok(Self::Draft),
            "active" => Ok(Self::Active),
            "ready" => Ok(Self::Ready),
            "in_progress" => Ok(Self::InProgress),
            "blocked" => Ok(Self::Blocked),
            "done" => Ok(Self::Done),
            "canceled" => Ok(Self::Canceled),
            other => anyhow::bail!(
                "invalid node state '{other}'; expected one of: draft, active, ready, in_progress, blocked, done, canceled"
            ),
        }
    }

    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Done | Self::Canceled)
    }

    pub fn valid_for(self, kind: NodeKind) -> bool {
        match kind {
            NodeKind::Capability => matches!(self, Self::Draft | Self::Active | Self::Canceled),
            NodeKind::Task => matches!(
                self,
                Self::Draft
                    | Self::Ready
                    | Self::InProgress
                    | Self::Blocked
                    | Self::Done
                    | Self::Canceled
            ),
        }
    }

    pub fn allowed_for(kind: NodeKind) -> &'static str {
        match kind {
            NodeKind::Capability => "draft, active, canceled",
            NodeKind::Task => "draft, ready, in_progress, blocked, done, canceled",
        }
    }
}

impl fmt::Display for NodeState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for NodeState {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EntryKind {
    Requirement,
    Boundary,
    Decision,
    Question,
    Assumption,
}

impl EntryKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Requirement => "requirement",
            Self::Boundary => "boundary",
            Self::Decision => "decision",
            Self::Question => "question",
            Self::Assumption => "assumption",
        }
    }

    pub fn parse(raw: &str) -> anyhow::Result<Self> {
        match raw.trim() {
            "requirement" => Ok(Self::Requirement),
            "boundary" => Ok(Self::Boundary),
            "decision" => Ok(Self::Decision),
            "question" => Ok(Self::Question),
            "assumption" => Ok(Self::Assumption),
            other => anyhow::bail!(
                "invalid entry kind '{other}'; expected one of: requirement, boundary, decision, question, assumption"
            ),
        }
    }
}

impl fmt::Display for EntryKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for EntryKind {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BoundaryAttribution {
    UserRequirement,
    UserCorrection,
    AgentProposal,
}

impl BoundaryAttribution {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UserRequirement => "user_requirement",
            Self::UserCorrection => "user_correction",
            Self::AgentProposal => "agent_proposal",
        }
    }

    pub fn parse(raw: &str) -> anyhow::Result<Self> {
        match raw.trim() {
            "user_requirement" | "requirement" => Ok(Self::UserRequirement),
            "user_correction" | "correction" => Ok(Self::UserCorrection),
            "agent_proposal" | "proposal" => Ok(Self::AgentProposal),
            other => anyhow::bail!(
                "invalid boundary attribution '{other}'; expected one of: user_requirement, user_correction, agent_proposal"
            ),
        }
    }
}

impl fmt::Display for BoundaryAttribution {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for BoundaryAttribution {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DispatchAgent {
    Claude,
    Codex,
    Antigravity,
}

impl DispatchAgent {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Antigravity => "antigravity",
        }
    }

    pub fn parse(raw: &str) -> anyhow::Result<Self> {
        match raw.trim() {
            "claude" => Ok(Self::Claude),
            "codex" => Ok(Self::Codex),
            "antigravity" => Ok(Self::Antigravity),
            other => anyhow::bail!(
                "invalid dispatch agent '{other}'; expected one of: claude, codex, antigravity"
            ),
        }
    }
}

impl fmt::Display for DispatchAgent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for DispatchAgent {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanActor {
    pub kind: String,
    pub pty_session_id: Option<Uuid>,
    pub agent_session_uuid: Option<Uuid>,
}

impl PlanActor {
    pub fn user() -> Self {
        Self {
            kind: "user".to_string(),
            pty_session_id: None,
            agent_session_uuid: None,
        }
    }

    pub fn system() -> Self {
        Self {
            kind: "system".to_string(),
            pty_session_id: None,
            agent_session_uuid: None,
        }
    }

    pub async fn for_pty(pool: &Pool, pty_session_id: Uuid) -> anyhow::Result<(Self, String)> {
        let row: Option<(String, Option<Uuid>)> = sqlx::query_as(
            "SELECT repo, current_session_uuid \
               FROM pty_sessions \
              WHERE id = $1 AND state = 'live'",
        )
        .bind(pty_session_id)
        .fetch_optional(pool)
        .await?;
        let (repo, agent_session_uuid) =
            row.ok_or_else(|| anyhow::anyhow!("live PTY session not found: {pty_session_id}"))?;
        Ok((
            Self {
                kind: "agent".to_string(),
                pty_session_id: Some(pty_session_id),
                agent_session_uuid,
            },
            repo,
        ))
    }
}

#[derive(Debug, Clone, thiserror::Error)]
#[error(
    "plan node {node_id} revision conflict: expected {expected}, current {current}; reread the node before retrying"
)]
pub struct RevisionConflict {
    pub node_id: Uuid,
    pub expected: i64,
    pub current: i64,
}

// ============================================================================
// Input structs
// ============================================================================

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CreateNodeInput {
    #[serde(default)]
    pub repo_name: String,
    #[serde(default)]
    pub parent_id: Option<Uuid>,
    #[serde(default)]
    pub kind: NodeKind,
    pub title: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub acceptance: String,
    #[serde(default)]
    pub size: Option<String>,
    #[serde(default)]
    pub state: Option<NodeState>,
    #[serde(default)]
    pub assigned_role: Option<String>,
    #[serde(default)]
    pub attach_current_pty: bool,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EditNodeInput {
    #[serde(default)]
    pub kind: Option<NodeKind>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub acceptance: Option<String>,
    /// Empty string clears the size.
    #[serde(default)]
    pub size: Option<String>,
    #[serde(default)]
    pub state: Option<NodeState>,
    /// Empty string clears the blocked reason.
    #[serde(default)]
    pub blocked_reason: Option<String>,
    /// Empty string clears the assigned role.
    #[serde(default)]
    pub assigned_role: Option<String>,
    #[serde(default)]
    pub superseded_by: Option<Uuid>,
    #[serde(default)]
    pub revision: Option<i64>,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MoveNodeInput {
    #[serde(default)]
    pub parent_id: Option<Uuid>,
    /// Move this node to top-level root (`parent_id = NULL`).
    #[serde(default)]
    pub to_root: bool,
    /// Place immediately after this sibling in the target parent.
    #[serde(default)]
    pub after_sibling_id: Option<Uuid>,
    /// Place at position 1 in the target parent.
    #[serde(default)]
    pub to_start: bool,
    #[serde(default)]
    pub revision: Option<i64>,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CreateEntryInput {
    pub kind: EntryKind,
    pub text: String,
    #[serde(default)]
    pub rationale: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub attribution: Option<BoundaryAttribution>,
    #[serde(default)]
    pub provisional: Option<bool>,
    #[serde(default)]
    pub blocking: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EditEntryInput {
    #[serde(default)]
    pub text: Option<String>,
    /// Empty string clears rationale.
    #[serde(default)]
    pub rationale: Option<String>,
    /// Empty string clears source.
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub attribution: Option<BoundaryAttribution>,
    #[serde(default)]
    pub provisional: Option<bool>,
    #[serde(default)]
    pub blocking: Option<bool>,
    #[serde(default)]
    pub answer_entry_id: Option<Uuid>,
    #[serde(default)]
    pub reopen: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RecordEvidenceInput {
    pub observation: String,
    #[serde(default)]
    pub reference: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum PatchOperation {
    CreateNode {
        /// Optional symbolic handle usable by later operations in the same patch via `parent_ref`.
        #[serde(default)]
        temp_id: Option<String>,
        #[serde(default)]
        parent_id: Option<Uuid>,
        /// Reference a `temp_id` created earlier in this patch as parent.
        #[serde(default)]
        parent_ref: Option<String>,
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
    },
    EditNode {
        node_id: Uuid,
        #[serde(flatten)]
        input: EditNodeInput,
    },
    MoveNode {
        node_id: Uuid,
        #[serde(flatten)]
        input: MoveNodeInput,
    },
    AddDependency {
        node_id: Uuid,
        depends_on_id: Uuid,
    },
    RemoveDependency {
        node_id: Uuid,
        depends_on_id: Uuid,
    },
    AddEntry {
        node_id: Uuid,
        #[serde(flatten)]
        input: CreateEntryInput,
    },
    EditEntry {
        entry_id: Uuid,
        #[serde(flatten)]
        input: EditEntryInput,
    },
    RetireEntry {
        entry_id: Uuid,
        #[serde(default)]
        superseded_by: Option<Uuid>,
    },
    SetBasis {
        node_id: Uuid,
        entry_ids: Vec<Uuid>,
    },
    RecordEvidence {
        node_id: Uuid,
        #[serde(flatten)]
        input: RecordEvidenceInput,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PlanPatchInput {
    #[serde(default)]
    pub reason: Option<String>,
    pub operations: Vec<PatchOperation>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DispatchNodeInput {
    pub node_id: Uuid,
    pub agent: DispatchAgent,
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub instructions: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct IntegrateNodeInput {
    pub node_id: Uuid,
    #[serde(default)]
    pub note: Option<String>,
}

// ============================================================================
// View structs
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActiveWorkerSummary {
    pub pty_id: Uuid,
    pub role: Option<String>,
    pub agent: Option<String>,
    pub state: String,
    pub workspace_id: Option<Uuid>,
    pub branch_name: Option<String>,
    pub session_uuid: Option<Uuid>,
    pub started_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlanNodeSummary {
    pub id: Uuid,
    pub repo_name: String,
    pub parent_id: Option<Uuid>,
    pub position: i32,
    pub kind: NodeKind,
    pub title: String,
    pub state: NodeState,
    pub size: Option<String>,
    pub assigned_role: Option<String>,
    pub revision: i64,
    pub is_leaf: bool,
    pub total_leaves: i32,
    pub done_leaves: i32,
    pub blocked_leaves: i32,
    pub ready_leaves: i32,
    pub open_questions: i32,
    pub active_worker: Option<ActiveWorkerSummary>,
    pub attached_pty_ids: Vec<Uuid>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlanTreeNode {
    pub depth: i32,
    pub root_id: Uuid,
    pub parent_id: Option<Uuid>,
    pub position: i32,
    pub id: Uuid,
    pub repo_name: String,
    pub kind: NodeKind,
    pub title: String,
    pub state: NodeState,
    pub size: Option<String>,
    pub assigned_role: Option<String>,
    pub is_leaf: bool,
    pub total_leaves: i32,
    pub done_leaves: i32,
    pub blocked_leaves: i32,
    pub open_questions: i32,
    pub dependency_count: i32,
    pub active_worker: Option<ActiveWorkerSummary>,
    pub attached_pty_ids: Vec<Uuid>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlanAncestor {
    pub id: Uuid,
    pub kind: NodeKind,
    pub title: String,
    #[serde(default)]
    pub body: String,
    pub state: NodeState,
    pub depth: i32,
    pub revision: i64,
    pub entries: Vec<PlanEntryView>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlanEntryView {
    pub id: Uuid,
    pub node_id: Uuid,
    pub position: i32,
    pub kind: EntryKind,
    pub text: String,
    pub rationale: Option<String>,
    pub source: Option<String>,
    pub attribution: Option<BoundaryAttribution>,
    pub provisional: bool,
    pub blocking: bool,
    pub answer_entry_id: Option<Uuid>,
    pub revision: i64,
    pub retired_at: Option<DateTime<Utc>>,
    pub superseded_by: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlanDependencyView {
    pub node_id: Uuid,
    pub kind: NodeKind,
    pub title: String,
    pub state: NodeState,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlanBasisView {
    pub entry_id: Uuid,
    pub node_id: Uuid,
    pub kind: EntryKind,
    pub text: String,
    pub recorded_revision: i64,
    pub current_revision: i64,
    pub retired: bool,
    pub stale: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct PlanEvidenceView {
    pub id: Uuid,
    pub node_id: Uuid,
    pub observation: String,
    pub reference: Option<String>,
    pub node_revision: i64,
    pub ancestor_revisions: serde_json::Value,
    pub actor_kind: String,
    pub pty_session_id: Option<Uuid>,
    pub agent_session_uuid: Option<Uuid>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct PlanAttachmentView {
    pub id: Uuid,
    pub node_id: Uuid,
    pub pty_session_id: Uuid,
    pub agent_session_uuid: Option<Uuid>,
    pub workspace_id: Option<Uuid>,
    pub claimed: bool,
    pub attached_at: DateTime<Utc>,
    pub detached_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct PlanWorktreeView {
    pub workspace_id: Uuid,
    pub branch_name: Option<String>,
    pub path: String,
    pub state: String,
    pub merge_target: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlanNodeView {
    pub id: Uuid,
    pub repo_name: String,
    pub parent_id: Option<Uuid>,
    pub root_id: Uuid,
    pub depth: i32,
    pub position: i32,
    pub kind: NodeKind,
    pub title: String,
    pub body: String,
    pub acceptance: String,
    pub size: Option<String>,
    pub state: NodeState,
    pub blocked_reason: Option<String>,
    pub assigned_role: Option<String>,
    pub superseded_by: Option<Uuid>,
    pub revision: i64,
    pub is_leaf: bool,
    pub dispatchable: bool,
    pub needs_review: bool,
    pub started_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub ancestors: Vec<PlanAncestor>,
    pub entries: Vec<PlanEntryView>,
    pub basis: Vec<PlanBasisView>,
    pub dependencies: Vec<PlanDependencyView>,
    pub dependents: Vec<PlanDependencyView>,
    pub evidence: Vec<PlanEvidenceView>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub diagrams: Vec<NodeDiagramView>,
    pub children: Vec<PlanNodeSummary>,
    pub attachments: Vec<PlanAttachmentView>,
    pub worktree: Option<PlanWorktreeView>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpenQuestionView {
    pub entry: PlanEntryView,
    pub node_title: String,
    pub ancestor_titles: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct PlanEventView {
    pub id: i64,
    pub node_id: Uuid,
    pub event_type: String,
    pub actor_kind: String,
    pub pty_session_id: Option<Uuid>,
    pub agent_session_uuid: Option<Uuid>,
    pub from_state: Option<String>,
    pub to_state: Option<String>,
    pub note: Option<String>,
    pub from_title: Option<String>,
    pub to_title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_revision: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub change_detail: Option<serde_json::Value>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlanPatchResult {
    pub applied: usize,
    #[serde(skip_serializing_if = "BTreeMap::is_empty", default)]
    pub created_node_ids: BTreeMap<String, Uuid>,
    pub touched_node_ids: Vec<Uuid>,
    pub nodes: Vec<PlanNodeView>,
}

// ============================================================================
// Dispatch / worker views (consumed by Milestone 3)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DispatchResult {
    pub pty_id: Uuid,
    pub workspace_id: Uuid,
    pub branch_name: String,
    pub node_id: Uuid,
    pub agent: DispatchAgent,
    pub role: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct WorkerSessionView {
    pub pty_id: Uuid,
    pub repo: String,
    pub node_id: Option<Uuid>,
    pub node_title: Option<String>,
    pub role: Option<String>,
    pub agent: Option<String>,
    pub state: String,
    pub exit_code: Option<i32>,
    pub workspace_id: Option<Uuid>,
    pub branch_name: Option<String>,
    pub started_at: DateTime<Utc>,
    pub ended_at: Option<DateTime<Utc>>,
    pub session_uuid: Option<Uuid>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerStatusView {
    pub session: WorkerSessionView,
    pub activity: Option<serde_json::Value>,
    pub operations: Vec<serde_json::Value>,
    pub latest_turn: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IntegrateResult {
    pub node_id: Uuid,
    pub merged_branch: String,
    pub target_branch: String,
    pub merge_commit: String,
    pub workspace_deleted: bool,
    pub node_state: NodeState,
}
