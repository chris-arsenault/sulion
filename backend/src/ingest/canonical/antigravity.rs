use serde_json::{Map, Value};
use uuid::Uuid;

use super::{content_kind_of, Block, CanonicalEvent, EventParser, Speaker};

pub struct AntigravityParser;

impl EventParser for AntigravityParser {
    fn agent_id(&self) -> &'static str {
        "antigravity"
    }

    fn parse(&self, value: &Value) -> CanonicalEvent {
        let kind = value["type"].as_str().unwrap_or("");
        let source = value["source"].as_str().unwrap_or("");
        let content = text_field(value, "content");
        let mut event = CanonicalEvent::empty(self.agent_id(), Speaker::Other);
        match (source, kind) {
            ("USER_EXPLICIT", "USER_INPUT") => {
                if let Some(prompt) = content.map(user_prompt) {
                    if !prompt.is_empty() && prompt != "/compact" {
                        event.speaker = Speaker::User;
                        event.blocks.push(Block::text(0, prompt));
                    }
                }
            }
            ("MODEL", "PLANNER_RESPONSE") => {
                event.speaker = Speaker::Assistant;
                if let Some(thinking) = text_field(value, "thinking") {
                    event.blocks.push(Block::thinking(0, thinking));
                }
                if let Some(text) = content {
                    event
                        .blocks
                        .push(Block::text(event.blocks.len() as i32, text));
                }
                add_tool_calls(&mut event, value);
            }
            ("SYSTEM", "SYSTEM_MESSAGE") if antigravity_parent(value).is_some() => {
                if let Some((_, prompt)) = content.and_then(|text| text.split_once('\n')) {
                    event.speaker = Speaker::User;
                    event.blocks.push(Block::text(0, prompt.trim()));
                }
            }
            ("MODEL", _) => add_tool_result(&mut event, value, content),
            _ => {}
        }
        event.is_meta = event.blocks.is_empty();
        event.content_kind = content_kind_of(&event.blocks);
        event
    }
}

pub(crate) fn antigravity_model(value: &Value) -> Option<&str> {
    (value["type"] == "PLANNER_RESPONSE" && value["source"] == "MODEL")
        .then(|| text_field(value, "model"))
        .flatten()
}

pub(crate) fn antigravity_parent(value: &Value) -> Option<Uuid> {
    if value["step_index"].as_u64()? != 0
        || value["type"] != "SYSTEM_MESSAGE"
        || value["source"] != "SYSTEM"
    {
        return None;
    }
    let header = text_field(value, "content")?
        .lines()
        .next()?
        .strip_prefix("[Message]")?;
    let id = header
        .split_whitespace()
        .find_map(|field| field.strip_prefix("sender="))?;
    Uuid::parse_str(id.trim_end_matches([']', ',', ')'])).ok()
}

fn user_prompt(text: &str) -> &str {
    if let Some(wrapped) = text.trim().strip_prefix("<USER_REQUEST>") {
        return wrapped
            .rsplit_once("</USER_REQUEST>")
            .map_or(wrapped, |(request, _)| request)
            .trim();
    }
    text.trim()
}

fn add_tool_calls(event: &mut CanonicalEvent, value: &Value) {
    let (Some(step), Some(calls)) = (value["step_index"].as_u64(), value["tool_calls"].as_array())
    else {
        return;
    };
    // agy writes each result at the planner step plus its call position plus one.
    for (index, call) in calls.iter().enumerate() {
        let Some(name) = text_field(call, "name") else {
            continue;
        };
        let Some(result_step) = step.checked_add(index as u64 + 1) else {
            continue;
        };
        event.blocks.push(Block::tool_use(
            event.blocks.len() as i32,
            format!("step-{result_step}"),
            name,
            tool_args(&call["args"]),
        ));
    }
}

fn add_tool_result(event: &mut CanonicalEvent, value: &Value, content: Option<&str>) {
    let Some(step) = value["step_index"].as_u64() else {
        return;
    };
    let status = value["status"].as_str();
    let output = content.or_else(|| text_field(value, "error"));
    if output.is_none() || !matches!(status, Some("DONE" | "ERROR" | "RUNNING" | "CANCELED")) {
        return;
    }
    let pair_id = format!("step-{step}");
    event.blocks.push(Block::tool_result(
        0,
        pair_id.clone(),
        output.map(str::to_string),
        matches!(status, Some("ERROR" | "CANCELED")),
        None,
    ));
    if let Some(child) = output.and_then(spawned_child) {
        event.related_tool_use_id = Some(pair_id);
        event.event_uuid = Some(child.to_string());
        event.subtype = Some("antigravity_subagent_started".to_string());
    }
}

fn spawned_child(output: &str) -> Option<Uuid> {
    let (_, payload) = output.split_once("Created the following subagent:")?;
    let child = serde_json::Deserializer::from_str(payload.trim_start())
        .into_iter::<Value>()
        .next()?
        .ok()?;
    Uuid::parse_str(child["conversationId"].as_str()?).ok()
}

fn tool_args(args: &Value) -> Value {
    let Some(fields) = args.as_object() else {
        return args.clone();
    };
    let mut decoded = Map::new();
    for (key, value) in fields {
        let name = match key.as_str() {
            "AbsolutePath" | "FilePath" | "TargetFile" | "DirectoryPath" | "Path" => "path",
            "CommandLine" => "command",
            "CodeContent" | "Content" => "content",
            "TargetContent" | "Target" => "old_text",
            "ReplacementContent" | "Replacement" => "new_text",
            "Edits" => "edits",
            "Description" | "toolSummary" => "description",
            "Prompt" => "prompt",
            "TypeName" => "agent",
            _ => key,
        };
        let value = value
            .as_str()
            .and_then(|string| super::parse_transcript_json(string.as_bytes()).ok())
            .unwrap_or_else(|| value.clone());
        let value = if name == "edits" {
            normalize_edits_array(value)
        } else {
            value
        };
        decoded.insert(name.to_string(), value);
    }
    Value::Object(decoded)
}

fn normalize_edits_array(value: Value) -> Value {
    let Value::Array(items) = value else {
        return value;
    };
    Value::Array(
        items
            .into_iter()
            .map(|item| {
                let Value::Object(fields) = item else {
                    return item;
                };
                let mut out = Map::with_capacity(fields.len());
                for (key, val) in fields {
                    let mapped = match key.as_str() {
                        "Target" | "TargetContent" => "old_text",
                        "Replacement" | "ReplacementContent" => "new_text",
                        _ => key.as_str(),
                    };
                    out.insert(mapped.to_string(), val);
                }
                Value::Object(out)
            })
            .collect(),
    )
}

fn text_field<'a>(value: &'a Value, field: &str) -> Option<&'a str> {
    value[field].as_str().filter(|text| !text.trim().is_empty())
}
