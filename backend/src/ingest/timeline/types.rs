use std::collections::HashSet;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::ingest::canonical::{Block, BlockKind, OperationCategory};

/// Claude Code writes local slash-command activity (`/model`, `/login`,
/// …) as plain `user` records whose text is wrapped in these tags. They
/// are terminal plumbing, not prompts: they must not seed turns and hide
/// with the rest of the bookkeeping.
pub(crate) const LOCAL_COMMAND_PREFIXES: &[&str] = &[
    "<command-name>",
    "<command-message>",
    "<local-command-stdout>",
    "<local-command-stderr>",
    "<local-command-caveat>",
];

pub(crate) fn is_local_command_text(text: &str) -> bool {
    let text = text.trim_start();
    LOCAL_COMMAND_PREFIXES
        .iter()
        .any(|prefix| text.starts_with(prefix))
}

/// System-record subtypes that are turn telemetry, not conversation:
/// hook execution summaries and turn timing. Hidden with the rest of
/// the bookkeeping.
pub(crate) const BOOKKEEPING_SYSTEM_SUBTYPES: &[&str] =
    &["stop_hook_summary", "turn_duration", "runtime_evidence"];

pub(crate) fn is_bookkeeping_system_subtype(subtype: Option<&str>) -> bool {
    subtype.is_some_and(|subtype| BOOKKEEPING_SYSTEM_SUBTYPES.contains(&subtype))
}

pub(crate) const BOOKKEEPING_KINDS: &[&str] = &[
    "agent-name",
    "api-request",
    "api-request-blob",
    "ai-title",
    "attachment",
    "bridge-session",
    "custom-title",
    "cost-state",
    "file-history-delta",
    "file-history-snapshot",
    "frame-link",
    "last-prompt",
    "inter_agent_communication_metadata",
    "mode",
    "permission-mode",
    "queue-operation",
    // Codex world-model snapshots ride along on most turns.
    "world_state",
    // Per-response usage accounting, one record per model response since the
    // 2026-09 Codex build. `token_count` still carries the session totals the
    // usage projection reads; this is telemetry, not conversation.
    "token_usage_record",
    // Claude Code 2.1.268+ writes `{"type":"atis-latch","atis":"",...}` on most
    // turns: session-scoped state with no content of its own.
    "atis-latch",
];

pub(crate) fn record_speaker<'a>(kind: &'a str, speaker: Option<&'a str>) -> &'a str {
    speaker.unwrap_or(match kind {
        "assistant" | "user" | "system" | "summary" => kind,
        _ => "other",
    })
}

/// Shared by the reducer and readers, including reads of older stored items.
/// Records with speaker `other` and no blocks are metadata, whatever their kind.
/// Retain unknown blocks: their content may need a newer parser.
pub(crate) fn is_bookkeeping_record(
    kind: &str,
    speaker: Option<&str>,
    subtype: Option<&str>,
    is_meta: bool,
    blocks: &[Block],
) -> bool {
    let speaker = record_speaker(kind, speaker);
    (speaker == "other" && blocks.is_empty())
        || is_meta
        || (BOOKKEEPING_KINDS.contains(&kind) && subtype != Some("queued_user_prompt"))
        || (speaker == "system" && is_bookkeeping_system_subtype(subtype))
        || (speaker == "user"
            && blocks
                .iter()
                .find(|block| block.kind == BlockKind::Text)
                .and_then(|block| block.text.as_deref())
                .is_some_and(is_local_command_text))
}

#[derive(Debug, Clone)]
pub struct StoredEvent {
    pub byte_offset: i64,
    pub timestamp: DateTime<Utc>,
    pub kind: String,
    pub agent: String,
    pub speaker: Option<String>,
    pub content_kind: Option<String>,
    pub event_uuid: Option<String>,
    pub parent_event_uuid: Option<String>,
    pub related_tool_use_id: Option<String>,
    pub is_sidechain: bool,
    pub is_meta: bool,
    pub subtype: Option<String>,
    /// Token accounting extracted from the raw payload at load time:
    /// Claude per-message usage, Antigravity per-step usage, or Codex cumulative totals.
    pub usage_json: Option<Value>,
    /// Receipt identity used to deduplicate per-turn usage.
    pub usage_message_id: Option<String>,
    /// Set when this event was merged in from a descendant session
    /// during parent projection. Subagent transcripts restart byte
    /// offsets at 0, so turn identity and turn routing must key on the
    /// origin session, not the offset alone.
    pub source_session: Option<Uuid>,
    pub blocks: Vec<Block>,
}
#[derive(Debug, Clone)]
pub struct ResolvedSession {
    pub session_uuid: Uuid,
    pub session_agent: Option<String>,
}

#[derive(Debug, Clone)]
pub enum SessionLookup {
    MissingPty,
    NoSession,
    Resolved(ResolvedSession),
}

#[derive(Debug, Clone, Default)]
pub struct SessionEventFilter {
    pub after: Option<i64>,
    pub limit: Option<i64>,
    pub kind: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SpeakerFacet {
    User,
    Assistant,
    ToolResult,
}

#[derive(Debug, Clone, Default)]
pub struct ProjectionFilters {
    pub hidden_speakers: HashSet<SpeakerFacet>,
    pub hidden_operation_categories: HashSet<OperationCategory>,
    pub errors_only: bool,
    pub show_bookkeeping: bool,
    pub show_sidechain: bool,
    pub file_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimelineResponse {
    pub session_uuid: Option<Uuid>,
    pub session_agent: Option<String>,
    pub total_event_count: i64,
    pub turns: Vec<TimelineTurn>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimelineSummaryResponse {
    pub session_uuid: Option<Uuid>,
    pub session_agent: Option<String>,
    pub total_event_count: i64,
    pub turns: Vec<TimelineTurnSummary>,
    /// Set when the session was purged to its turn digest: the turns
    /// listed here have markdown and files but no operations or chunks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimelineTurnSummary {
    pub id: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_key: Option<String>,
    pub preview: String,
    pub start_timestamp: DateTime<Utc>,
    pub end_timestamp: DateTime<Utc>,
    pub duration_ms: i64,
    pub event_count: usize,
    pub operation_count: usize,
    pub operation_badges: Vec<TimelineOperationBadge>,
    pub thinking_count: usize,
    pub has_errors: bool,
    #[serde(default)]
    pub is_sidechain: bool,
    #[serde(default)]
    pub input_tokens: i64,
    #[serde(default)]
    pub output_tokens: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pty_session_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_uuid: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_state: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimelineOperationBadge {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub operation_type: Option<String>,
    pub count: usize,
    /// Operations in this badge whose result has not arrived yet.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub pending_count: usize,
}

fn is_zero(value: &usize) -> bool {
    *value == 0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimelineTurnDetailResponse {
    pub session_uuid: Uuid,
    pub session_agent: Option<String>,
    pub turn: TimelineTurn,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<DateTime<Utc>>,
    /// The session's projected byte offset this read reflects; pass it back
    /// as `since`.
    #[serde(default)]
    pub through: i64,
    /// Set when the read asked for changes after this offset: `turn` then
    /// holds only the items and tool pairs changed after it, and no digest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimelineTurn {
    pub id: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_key: Option<String>,
    pub preview: String,
    pub user_prompt_text: Option<String>,
    pub start_timestamp: DateTime<Utc>,
    pub end_timestamp: DateTime<Utc>,
    pub duration_ms: i64,
    pub event_count: usize,
    pub operation_count: usize,
    pub tool_pairs: Vec<TimelineToolPair>,
    pub thinking_count: usize,
    pub has_errors: bool,
    #[serde(default)]
    pub is_sidechain: bool,
    #[serde(default)]
    pub input_tokens: i64,
    #[serde(default)]
    pub output_tokens: i64,
    pub markdown: String,
    /// One entry per visible event, in order; readers group consecutive
    /// assistant items.
    pub items: Vec<TimelineItem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pty_session_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_uuid: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_state: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimelineToolPair {
    pub id: String,
    pub name: String,
    pub raw_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub operation_type: Option<String>,
    pub category: Option<OperationCategory>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<TimelineToolResult>,
    pub is_error: bool,
    pub is_pending: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub file_touches: Vec<TimelineFileTouch>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subagent: Option<Box<TimelineSubagent>>,
}

fn default_change_kind() -> String {
    "reference".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TimelineFileTouch {
    pub repo: String,
    pub path: String,
    pub touch_kind: String,
    pub is_write: bool,
    #[serde(default = "default_change_kind")]
    pub change_kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_sha: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimelineToolResult {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub payload: Option<Value>,
    pub is_error: bool,
}

/// A spawning call's transcript, by reference: a whole child session, or
/// sidechain turns of this one. Readers fetch its turns on demand.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimelineSubagent {
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_operation: Option<String>,
    pub event_count: usize,
    #[serde(default)]
    pub turn_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_uuid: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub turn_ids: Vec<i64>,
}

/// One visible event of a turn, keyed by its byte offset.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimelineItem {
    pub offset: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<DateTime<Utc>>,
    #[serde(flatten)]
    pub chunk: TimelineChunk,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TimelineChunk {
    Assistant {
        items: Vec<TimelineAssistantItem>,
        // Older projections use this field for thinking. Older clients still
        // expect the array to be present when it is empty.
        #[serde(default)]
        thinking: Vec<String>,
    },
    Summary {
        subtype: Option<String>,
        text: String,
    },
    System {
        subtype: Option<String>,
        text: String,
        is_meta: bool,
    },
    AgentMessage {
        author: String,
        recipient: String,
        message_type: Option<String>,
        text: String,
    },
    Generic {
        label: String,
        details: TimelineGenericDetails,
        #[serde(default)]
        is_meta: bool,
    },
}

impl TimelineChunk {
    /// Classify on read as well as write so stored items from older projections
    /// expose the same bookkeeping flag to REST and streaming clients.
    pub(crate) fn classify_bookkeeping(&mut self) {
        match self {
            Self::System {
                subtype, is_meta, ..
            } => *is_meta |= is_bookkeeping_system_subtype(subtype.as_deref()),
            Self::Generic {
                label,
                details,
                is_meta,
            } => {
                *is_meta = is_bookkeeping_record(
                    label,
                    details.speaker.as_deref(),
                    details.subtype.as_deref(),
                    *is_meta,
                    &details.blocks,
                );
            }
            _ => {}
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TimelineAssistantItem {
    Text { text: String },
    Thinking { text: String },
    Tool { pair_id: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimelineGenericDetails {
    pub event_uuid: Option<String>,
    pub parent_event_uuid: Option<String>,
    pub related_tool_use_id: Option<String>,
    pub subtype: Option<String>,
    pub speaker: Option<String>,
    pub content_kind: Option<String>,
    pub blocks: Vec<Block>,
}
