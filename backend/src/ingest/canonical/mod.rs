//! Canonical event model — agent-agnostic structured representation of
//! a Claude Code / Codex / custom-agent JSONL record.
//!
//! The goal: the database is the integration point. REST handlers and
//! frontend renderers read canonical blocks + canonical tool names and
//! never inspect the raw `payload.message.content` shape. When Claude
//! changes its JSONL format, or a new agent gets plugged in, we only
//! touch one parser file; everything downstream is stable.
//!
//! Raw `events.payload` stays in the DB alongside the canonical blocks
//! as a forensic fallback and as the source for re-derivation should
//! the block shape evolve.

use serde_json::Value;

mod antigravity;
mod claude;
mod claude_text;
mod code_mode;
mod codex;
#[cfg(test)]
mod tests;
mod tools;
mod types;

pub use antigravity::AntigravityParser;
pub(crate) use antigravity::{antigravity_model, antigravity_parent};
pub(crate) use claude::claude_compaction_subtype;
pub use claude::ClaudeParser;
pub use codex::{codex_record_kind, CodexParser};
pub use tools::canonicalize_tool_name;
pub use types::{Block, BlockKind, CanonicalEvent, ContentKind, OperationCategory, Speaker};

pub(crate) use tools::canonicalize_tool_result_payload;
pub(crate) use types::content_kind_of;

pub trait EventParser: Send + Sync {
    fn agent_id(&self) -> &'static str;
    fn parse(&self, value: &Value) -> CanonicalEvent;
}

/// Postgres rejects NUL in both JSONB and text. Normalize after each JSON
/// decode (including encoded tool arguments) so literal backslashes survive.
pub(super) fn parse_transcript_json(bytes: &[u8]) -> serde_json::Result<Value> {
    let mut value = serde_json::from_slice(bytes)?;
    show_nuls(&mut value);
    Ok(value)
}

fn show_nuls(value: &mut Value) {
    match value {
        Value::String(text) if text.contains('\0') => *text = text.replace('\0', "␀"),
        Value::Array(items) => items.iter_mut().for_each(show_nuls),
        Value::Object(fields) => {
            let mut keys = Vec::new();
            for (key, field) in fields.iter_mut() {
                if key.contains('\0') {
                    keys.push(key.clone());
                }
                show_nuls(field);
            }
            // Keys can contain NUL too. Keep both fields if a literal ␀
            // already occupies the replacement key.
            for key in keys {
                let mut replacement = key.replace('\0', "␀");
                while fields.contains_key(&replacement) {
                    replacement.push('␀');
                }
                let field = fields.remove(&key).unwrap();
                fields.insert(replacement, field);
            }
        }
        _ => {}
    }
}
