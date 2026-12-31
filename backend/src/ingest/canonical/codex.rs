use serde_json::Value;

use super::{content_kind_of, Block, CanonicalEvent, ContentKind, EventParser, Speaker};

pub struct CodexParser;

impl EventParser for CodexParser {
    fn agent_id(&self) -> &'static str {
        "codex"
    }

    fn parse(&self, value: &Value) -> CanonicalEvent {
        let kind = codex_record_kind(value).unwrap_or("");
        match kind {
            "response_item" => parse_codex_response_item(value),
            "event_msg" => parse_codex_event_msg(value),
            "session_meta" | "turn_context" | "compacted" | "token_usage_record" => {
                CanonicalEvent {
                    agent: self.agent_id(),
                    speaker: Speaker::System,
                    content_kind: ContentKind::None,
                    event_uuid: None,
                    parent_event_uuid: None,
                    related_tool_use_id: None,
                    is_sidechain: false,
                    is_meta: true,
                    subtype: Some(kind.to_string()),
                    blocks: Vec::new(),
                }
            }
            _ => CanonicalEvent {
                agent: self.agent_id(),
                speaker: Speaker::Other,
                content_kind: ContentKind::None,
                event_uuid: None,
                parent_event_uuid: None,
                related_tool_use_id: None,
                is_sidechain: false,
                is_meta: true,
                subtype: Some(kind.to_string()),
                blocks: vec![Block::unknown(0, value.clone())],
            },
        }
    }
}

pub fn codex_record_kind(value: &Value) -> Option<&str> {
    value
        .get("kind")
        .and_then(|v| v.as_str())
        .or_else(|| value.get("type").and_then(|v| v.as_str()))
}

fn parse_codex_response_item(value: &Value) -> CanonicalEvent {
    let payload = value.get("payload").unwrap_or(&Value::Null);
    let subtype = payload
        .get("type")
        .and_then(|v| v.as_str())
        .unwrap_or("response_item");
    match subtype {
        "agent_message" => {
            let author = payload
                .get("author")
                .and_then(Value::as_str)
                .unwrap_or("unknown agent");
            let recipient = payload
                .get("recipient")
                .and_then(Value::as_str)
                .unwrap_or("unknown recipient");
            let mut blocks = vec![Block::text(
                0,
                format!("Agent message: {author} → {recipient}"),
            )];
            if let Some(items) = payload.get("content").and_then(Value::as_array) {
                for item in items {
                    let text = item.get("text").and_then(Value::as_str).or_else(|| {
                        (item.get("type").and_then(Value::as_str) == Some("encrypted_content"))
                            .then_some("[Encrypted agent message; plaintext unavailable]")
                    });
                    if let Some(text) = text {
                        blocks.push(Block::text(blocks.len() as i32, text.to_owned()));
                    } else {
                        blocks.push(Block::unknown(blocks.len() as i32, item.clone()));
                    }
                }
            }
            CanonicalEvent {
                event_uuid: payload.get("id").and_then(Value::as_str).map(str::to_owned),
                ..codex_event(Speaker::System, subtype, blocks)
            }
        }
        "message" => {
            let role = payload
                .get("role")
                .and_then(|v| v.as_str())
                .unwrap_or("other");
            let speaker = match role {
                "user" => Speaker::User,
                "assistant" => Speaker::Assistant,
                "developer" | "system" => Speaker::System,
                _ => Speaker::Other,
            };
            let is_meta = matches!(role, "developer" | "system");
            let blocks = match payload.get("content") {
                Some(Value::Array(items)) => parse_codex_message_items(items),
                Some(Value::String(s)) => vec![Block::text(0, s.clone())],
                _ => Vec::new(),
            };
            CanonicalEvent {
                is_meta,
                ..codex_event(speaker, subtype, blocks)
            }
        }
        "reasoning" => {
            let text = codex_reasoning_text(payload).unwrap_or_default();
            codex_event(Speaker::Assistant, subtype, vec![Block::thinking(0, text)])
        }
        "function_call" | "custom_tool_call" => {
            let call_id = payload
                .get("call_id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let mut name = payload
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or(subtype)
                .to_string();
            if let Some(namespace) = payload
                .get("namespace")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                name = format!("{namespace}.{name}");
            }
            let input = if subtype == "function_call" {
                parse_json_string(payload.get("arguments"))
            } else {
                payload.get("input").cloned().unwrap_or(Value::Null)
            };
            let blocks = vec![Block::tool_use(0, call_id, name, input)];
            codex_event(Speaker::Assistant, subtype, blocks)
        }
        "function_call_output" | "custom_tool_call_output" => {
            let call_id = payload
                .get("call_id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let text = payload.get("output").and_then(value_to_text);
            // A Code Mode cell reports its own failure only in the
            // execution envelope's first line, never as `is_error`.
            let is_error = payload
                .get("is_error")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
                || text
                    .as_deref()
                    .and_then(|text| text.lines().next())
                    .is_some_and(|line| line.trim_end() == "Script failed");
            let blocks = vec![Block::tool_result(0, call_id.clone(), text, is_error, None)];
            CanonicalEvent {
                related_tool_use_id: Some(call_id),
                ..codex_event(Speaker::System, subtype, blocks)
            }
        }
        _ => CanonicalEvent {
            is_meta: true,
            ..codex_event(Speaker::System, subtype, Vec::new())
        },
    }
}

/// A Codex event with no identity links, outside any sidechain.
fn codex_event(speaker: Speaker, subtype: &str, blocks: Vec<Block>) -> CanonicalEvent {
    CanonicalEvent {
        agent: "codex",
        speaker,
        content_kind: content_kind_of(&blocks),
        event_uuid: None,
        parent_event_uuid: None,
        related_tool_use_id: None,
        is_sidechain: false,
        is_meta: false,
        subtype: Some(subtype.to_string()),
        blocks,
    }
}

fn parse_codex_event_msg(value: &Value) -> CanonicalEvent {
    let payload = value.get("payload").unwrap_or(&Value::Null);
    let subtype = payload
        .get("type")
        .and_then(|v| v.as_str())
        .unwrap_or("event_msg");
    let mut blocks = Vec::new();
    if subtype == "item_completed" {
        if let Some(item) = payload.get("item") {
            // Ordinary AgentMessage completions mirror a response_item. Async
            // delivery has only this receipt and the tool call that sent it.
            if item["type"] == "AgentMessage" && item["delivery"] == "async" {
                if let Some(content) = item["content"].as_array() {
                    let blocks: Vec<_> = content
                        .iter()
                        .filter(|part| part["type"] == "Text")
                        .filter_map(|part| part["text"].as_str())
                        .filter(|text| !text.is_empty())
                        .enumerate()
                        .map(|(ord, text)| Block::text(ord as i32, text.to_owned()))
                        .collect();
                    if !blocks.is_empty() {
                        return codex_event(Speaker::Assistant, "async_agent_message", blocks);
                    }
                }
            }
            if matches!(
                item.get("type").and_then(Value::as_str),
                Some("CommandExecution" | "FileChange" | "Extension" | "ImageView")
            ) {
                let id = item.get("id").and_then(Value::as_str).unwrap_or("");
                blocks.push(Block::tool_result(
                    0,
                    id,
                    None,
                    runtime_item_failed(item),
                    Some(serde_json::json!({
                        "runtime_item": item,
                        "started_at_ms": payload.get("started_at_ms"),
                        "completed_at_ms": payload.get("completed_at_ms"),
                    })),
                ));
            }
        }
    }
    CanonicalEvent {
        agent: "codex",
        speaker: Speaker::System,
        content_kind: content_kind_of(&blocks),
        event_uuid: None,
        parent_event_uuid: None,
        related_tool_use_id: payload
            .get("call_id")
            .and_then(|v| v.as_str())
            .map(ToString::to_string),
        is_sidechain: false,
        is_meta: true,
        subtype: Some(subtype.to_string()),
        blocks,
    }
}

/// A completed Codex runtime item failed: a non-zero exit or a failed status.
fn runtime_item_failed(item: &Value) -> bool {
    item.get("exit_code")
        .and_then(Value::as_i64)
        .is_some_and(|n| n != 0)
        || item.get("status").and_then(Value::as_str) == Some("failed")
}

fn parse_codex_message_items(items: &[Value]) -> Vec<Block> {
    let mut blocks = Vec::new();
    for (i, item) in items.iter().enumerate() {
        let ord = i as i32;
        let ty = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
        match ty {
            "input_text" | "output_text" => {
                let text = item
                    .get("text")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                blocks.push(Block::text(ord, text));
            }
            _ => blocks.push(Block::unknown(ord, item.clone())),
        }
    }
    blocks
}

fn codex_reasoning_text(payload: &Value) -> Option<String> {
    let summary = payload.get("summary")?.as_array()?;
    let mut parts = Vec::new();
    for item in summary {
        if let Some(s) = item.as_str() {
            if !s.trim().is_empty() {
                parts.push(s.to_string());
            }
            continue;
        }
        if let Some(s) = item.get("text").and_then(|v| v.as_str()) {
            if !s.trim().is_empty() {
                parts.push(s.to_string());
            }
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("\n"))
    }
}

fn parse_json_string(value: Option<&Value>) -> Value {
    let Some(Value::String(raw)) = value else {
        return value.cloned().unwrap_or(Value::Null);
    };
    super::parse_transcript_json(raw.as_bytes()).unwrap_or_else(|_| Value::String(raw.clone()))
}

fn value_to_text(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        Value::Array(parts) => {
            let mut out = Vec::new();
            for part in parts {
                if let Some(text) = value_to_text(part) {
                    if !text.trim().is_empty() {
                        out.push(text);
                    }
                }
            }
            if out.is_empty() {
                None
            } else {
                Some(out.join("\n"))
            }
        }
        Value::Object(obj) => obj
            .get("text")
            .and_then(|v| v.as_str())
            .map(ToString::to_string)
            .or_else(|| Some(Value::Object(obj.clone()).to_string())),
        other => Some(other.to_string()),
    }
}
