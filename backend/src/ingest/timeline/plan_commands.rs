//! Plan invocation metadata derived from recorded shell commands. Shell text
//! is parsed, never evaluated; the CLI remains the argument grammar owner.

use std::collections::HashMap;

use ast_grep_core::tree_sitter::LanguageExt;
use ast_grep_language::SupportLang;
use serde_json::{json, Value};
use tree_sitter::Node;
use uuid::Uuid;

use crate::ingest::canonical::OperationCategory;

#[derive(Default)]
struct Commands {
    plans: Vec<Value>,
    other: bool,
}

pub(crate) fn project(
    input: &mut Value,
    operation_type: &mut Option<String>,
    category: &mut Option<OperationCategory>,
) -> bool {
    let mut commands = Commands::default();
    inspect_input(input, &mut commands);
    if commands.plans.is_empty() {
        return false;
    }
    if !commands.other {
        *operation_type = Some("sulion_plan".into());
        *category = Some(OperationCategory::Plan);
    }
    input["plan_commands"] = Value::Array(commands.plans);
    true
}

fn inspect_input(input: &Value, commands: &mut Commands) {
    commands.other |= input.get("file_edits").is_some();
    if let Some(operations) = input.get("operations").and_then(Value::as_array) {
        for operation in operations {
            inspect_input(&operation["input"], commands);
        }
        return;
    }
    let Some(command) = input
        .get("command")
        .or_else(|| input.get("cmd"))
        .and_then(Value::as_str)
    else {
        commands.other = true;
        return;
    };
    let mut parser = tree_sitter::Parser::new();
    if parser
        .set_language(&SupportLang::Bash.get_ts_language())
        .is_err()
    {
        commands.other = true;
        return;
    }
    if let Some(tree) = parser.parse(command, None) {
        commands.other |= tree.root_node().has_error();
        visit(tree.root_node(), command, commands);
    }
}

fn visit(node: Node<'_>, source: &str, commands: &mut Commands) {
    match node.kind() {
        "command" => {
            let tokens = command_tokens(node, source);
            match plan_arguments(&tokens) {
                Some(args) => commands.plans.push(metadata(args)),
                None => commands.other |= tokens.first().and_then(Option::as_deref) != Some("cd"),
            }
            return;
        }
        // Quoted examples, heredoc bodies and function declarations are not
        // invocations of the commands they contain.
        "function_definition" | "heredoc_body" | "string" | "raw_string" | "comment" => return,
        _ => {}
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        visit(child, source, commands);
    }
}

fn command_tokens(node: Node<'_>, source: &str) -> Vec<Option<String>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor)
        .filter(|child| {
            !matches!(
                child.kind(),
                "variable_assignment" | "file_redirect" | "heredoc_redirect"
            )
        })
        .map(|child| literal(child, source))
        .collect()
}

fn literal(node: Node<'_>, source: &str) -> Option<String> {
    let text = node.utf8_text(source.as_bytes()).ok()?;
    match node.kind() {
        "raw_string" => Some(text.strip_prefix('\'')?.strip_suffix('\'')?.to_string()),
        "command_name" | "concatenation" => {
            let mut cursor = node.walk();
            node.named_children(&mut cursor)
                .map(|child| literal(child, source))
                .collect::<Option<Vec<_>>>()
                .map(|parts| parts.concat())
        }
        "word" | "number" | "string_content" => unescape(text, false),
        "string" => {
            let mut cursor = node.walk();
            if node
                .named_children(&mut cursor)
                .any(|child| child.kind() != "string_content")
            {
                return None;
            }
            unescape(text.strip_prefix('"')?.strip_suffix('"')?, true)
        }
        _ => None,
    }
}

fn unescape(text: &str, quoted: bool) -> Option<String> {
    let mut output = String::new();
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            output.push(ch);
            continue;
        }
        let next = chars.next()?;
        if next == '\n' {
            continue;
        }
        if quoted && !matches!(next, '$' | '`' | '"' | '\\') {
            output.push('\\');
        }
        output.push(next);
    }
    Some(output)
}

fn plan_arguments(tokens: &[Option<String>]) -> Option<&[Option<String>]> {
    let mut index = 0;
    loop {
        let token = tokens.get(index)?.as_deref()?;
        let program = token.rsplit('/').next()?;
        match program {
            "env" | "command" | "sudo" => {
                index += 1;
                while tokens
                    .get(index)
                    .and_then(Option::as_deref)
                    .is_some_and(|word| word == "--" || word == "-n" || word.contains('='))
                {
                    index += 1;
                }
            }
            "with-cred" => {
                index += 1;
                if tokens.get(index)?.as_deref()? != "--" {
                    return None;
                }
                index += 1;
            }
            "timeout" => {
                index += 1;
                if tokens.get(index)?.as_deref()? == "--" {
                    index += 1;
                }
                tokens.get(index)?.as_deref()?;
                index += 1;
            }
            "sulion" if tokens.get(index + 1)?.as_deref()? == "plan" => {
                return Some(&tokens[index + 2..])
            }
            _ => return None,
        }
    }
}

fn metadata(tokens: &[Option<String>]) -> Value {
    let mut tokens = tokens.to_vec();
    if let Some(index) = tokens
        .iter()
        .position(|token| token.as_deref() == Some("--json"))
    {
        tokens.remove(index);
    }
    let command = tokens
        .first()
        .map_or("help", |token| token.as_deref().unwrap_or("unknown"));
    let action = match command {
        "entry" => two_word_action("entry", tokens.get(1)),
        "worker" => two_word_action("worker", tokens.get(1)),
        "diagram" => two_word_action("diagram", tokens.get(1)),
        "-h" | "--help" => "help".into(),
        _ => command.to_owned(),
    };
    let mut output = json!({ "action": action });
    if tokens.iter().any(Option::is_none) || tokens.is_empty() {
        return output;
    }
    let mut args: Vec<String> = tokens.iter().filter_map(Clone::clone).collect();
    args.remove(0);

    if command == "diagram" {
        populate_diagram_metadata(&args, &mut output);
        return output;
    }

    let sentinels = substitute_non_uuid_refs(command, &mut args);
    let Ok(request) = crate::plan_cli::parse_plan_request(command, &mut args) else {
        return output;
    };
    let Ok(mut request) = serde_json::to_value(request) else {
        return output;
    };
    if !sentinels.is_empty() {
        restore_sentinels(&mut request, &sentinels);
    }
    let fields = request.get("input").unwrap_or(&request);

    for key in [
        "title",
        "body",
        "acceptance",
        "size",
        "state",
        "blocked_reason",
        "assigned_role",
        "note",
        "parent_id",
        "after_sibling_id",
        "kind",
        "text",
        "rationale",
        "source",
        "attribution",
        "answer_entry_id",
        "observation",
        "reference",
        "agent",
        "role",
        "instructions",
    ] {
        if let Some(value) = fields.get(key).filter(|v| is_non_empty(v)) {
            output[key] = value.clone();
        }
    }

    for flag in [
        "to_root",
        "to_start",
        "provisional",
        "reopen",
        "include_closed",
    ] {
        if let Some(value) = fields
            .get(flag)
            .or_else(|| request.get(flag))
            .filter(|v| v.as_bool() == Some(true))
        {
            output[flag] = value.clone();
        }
    }
    if let Some(blocking) = fields.get("blocking").filter(|v| v.is_boolean()) {
        output["blocking"] = blocking.clone();
    }
    if output.get("note").is_none() {
        if let Some(reason) = fields.get("reason").filter(|v| is_non_empty(v)) {
            output["note"] = reason.clone();
        }
    }

    for key in [
        "node_id",
        "root_id",
        "depends_on_id",
        "entry_id",
        "entry_ids",
        "superseded_by",
        "pty_id",
    ] {
        if let Some(value) = request
            .get(key)
            .or_else(|| fields.get(key))
            .filter(|v| is_non_empty(v))
        {
            output[key] = value.clone();
        }
    }

    if let Some(operations) = fields.get("operations").and_then(Value::as_array) {
        output["operation_count"] = json!(operations.len());
    }

    output
}

/// Replace non-UUID node/entry/worker references (e.g. `#1`, short hex prefix,
/// or title) with unique sentinel UUIDs so `plan_cli::parse_plan_request` can
/// parse the remaining flags without failing on unresolved references. Returns
/// the sentinel-string -> original-reference map so callers can restore the
/// raw reference text in the projected metadata.
fn substitute_non_uuid_refs(command: &str, args: &mut [String]) -> HashMap<String, String> {
    let mut sentinels = HashMap::new();
    let mut counter: u128 = 1;
    let mut make_sentinel = |raw: &str| -> String {
        if Uuid::parse_str(raw).is_ok() {
            return raw.to_string();
        }
        let id = Uuid::from_u128(0x0000_0000_0000_4000_8000_0000_0000_0000 | counter);
        counter += 1;
        let sentinel = id.to_string();
        sentinels.insert(sentinel.clone(), raw.to_string());
        sentinel
    };

    let sub = args.first().cloned();
    let mut has_explicit_node = false;
    let mut has_explicit_root = false;
    let mut has_clear = false;
    let mut positional_indices = Vec::new();

    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if is_flag_for(command, sub.as_deref(), arg) {
            if arg == "--clear" {
                has_clear = true;
            }
            i += 1;
            continue;
        }
        if is_value_option(arg) {
            if let [option, value, ..] = &mut args[i..] {
                substitute_option_value(
                    command,
                    option,
                    value,
                    &mut has_explicit_node,
                    &mut has_explicit_root,
                    &mut make_sentinel,
                );
            }
            i += 2;
            continue;
        }
        if arg.starts_with("--") {
            i += 1;
            continue;
        }
        positional_indices.push(i);
        i += 1;
    }

    match command {
        "tree" | "show" | "history" | "detach" | "edit" => {
            if !has_explicit_node {
                if let Some(&pos) = positional_indices.first() {
                    args[pos] = make_sentinel(&args[pos]);
                }
            }
        }
        "ready" | "questions" | "workers" => {
            if !has_explicit_root {
                if let Some(&pos) = positional_indices.first() {
                    args[pos] = make_sentinel(&args[pos]);
                }
            }
        }
        "move" | "depend" | "attach" | "dispatch" | "integrate" => {
            if let Some(&pos) = positional_indices.first() {
                args[pos] = make_sentinel(&args[pos]);
            }
        }
        "basis" => {
            if let Some(&first) = positional_indices.first() {
                args[first] = make_sentinel(&args[first]);
            }
            if !has_clear {
                for &pos in positional_indices.iter().skip(1) {
                    let parts: Vec<String> = args[pos]
                        .split(',')
                        .map(|part| {
                            let trimmed = part.trim();
                            if trimmed.is_empty() {
                                String::new()
                            } else {
                                make_sentinel(trimmed)
                            }
                        })
                        .collect();
                    args[pos] = parts.join(",");
                }
            }
        }
        "evidence" => {
            if !has_explicit_node && positional_indices.len() >= 2 {
                let pos = positional_indices[0];
                args[pos] = make_sentinel(&args[pos]);
            }
        }
        "entry" => {
            let subcmd = positional_indices.first().map(|&idx| args[idx].as_str());
            if matches!(subcmd, Some("edit" | "retire")) {
                if let Some(&pos) = positional_indices.get(1) {
                    args[pos] = make_sentinel(&args[pos]);
                }
            }
        }
        "worker" => {
            let subcmd = positional_indices.first().map(|&idx| args[idx].as_str());
            if matches!(subcmd, Some("status" | "interrupt")) {
                if let Some(&pos) = positional_indices.get(1) {
                    args[pos] = make_sentinel(&args[pos]);
                }
            }
        }
        _ => {}
    }

    sentinels
}

fn substitute_option_value(
    command: &str,
    option: &str,
    value: &mut String,
    has_explicit_node: &mut bool,
    has_explicit_root: &mut bool,
    make_sentinel: &mut impl FnMut(&str) -> String,
) {
    match option {
        "--node" => {
            *has_explicit_node = true;
            *value = make_sentinel(value);
        }
        "--root" => {
            *has_explicit_root = true;
            *value = make_sentinel(value);
        }
        "--under" => {
            if !(command == "move" && value == "root") {
                *value = make_sentinel(value);
            }
        }
        "--after" => {
            if !(command == "move" && value == "start") {
                *value = make_sentinel(value);
            }
        }
        "--on" | "--remove" | "--superseded-by" | "--answer" => {
            *value = make_sentinel(value);
        }
        _ => {}
    }
}

fn is_flag_for(command: &str, sub: Option<&str>, arg: &str) -> bool {
    match arg {
        "--all" | "--attach" | "--clear" | "--non-blocking" | "--reopen" | "--json" => true,
        "--provisional" => !(command == "entry" && sub == Some("edit")),
        _ => false,
    }
}

fn is_value_option(arg: &str) -> bool {
    matches!(
        arg,
        "--node"
            | "--root"
            | "--under"
            | "--after"
            | "--on"
            | "--remove"
            | "--superseded-by"
            | "--answer"
            | "--title"
            | "--kind"
            | "--body"
            | "--acceptance"
            | "--state"
            | "--blocked-reason"
            | "--size"
            | "--role"
            | "--revision"
            | "--note"
            | "--ref"
            | "--reference"
            | "--agent"
            | "--instructions"
            | "--rationale"
            | "--source"
            | "--attribution"
            | "--text"
            | "--blocking"
            | "--provisional"
    )
}

fn restore_sentinels(value: &mut Value, sentinels: &HashMap<String, String>) {
    match value {
        Value::String(s) => {
            if let Some(original) = sentinels.get(s.as_str()) {
                *s = original.clone();
            }
        }
        Value::Array(items) => {
            for item in items {
                restore_sentinels(item, sentinels);
            }
        }
        Value::Object(map) => {
            for v in map.values_mut() {
                restore_sentinels(v, sentinels);
            }
        }
        _ => {}
    }
}

fn two_word_action(prefix: &str, sub: Option<&Option<String>>) -> String {
    sub.and_then(Option::as_deref)
        .map_or_else(|| prefix.into(), |action| format!("{prefix} {action}"))
}

fn is_non_empty(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::String(s) => !s.is_empty(),
        Value::Array(items) => !items.is_empty(),
        _ => true,
    }
}

fn populate_diagram_metadata(args: &[String], output: &mut Value) {
    let mut iter = args.iter().skip(1);
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--node" => {
                if let Some(val) = iter.next() {
                    output["node_id"] = json!(val);
                }
            }
            "--workspace" => {
                if let Some(val) = iter.next() {
                    output["workspace_id"] = json!(val);
                }
            }
            "--room" => {
                if let Some(val) = iter.next() {
                    output["room_id"] = json!(val);
                }
            }
            "--title" => {
                if let Some(val) = iter.next() {
                    output["title"] = json!(val);
                }
            }
            "--object" => {
                if let Some(val) = iter.next() {
                    output["object_id"] = json!(val);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests;
