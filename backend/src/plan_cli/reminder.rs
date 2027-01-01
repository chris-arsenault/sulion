use serde_json::Value;

use super::{call, display, print_plan_data, ControlRequest};

const MAX_REMINDER_ITEMS: usize = 8;
const MAX_LINE_CHARS: usize = 140;

fn truncate(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

/// Format a compact inherited-boundaries & blocking-questions reminder from a
/// `PlanNodeView` JSON payload, capped so deep trees stay readable.
pub(super) fn format_reminder(node: &Value) -> String {
    let mut items: Vec<String> = Vec::new();

    let push_entry = |items: &mut Vec<String>, entry: &Value| {
        if !entry["retired_at"].is_null() {
            return;
        }
        let kind = entry["kind"].as_str().unwrap_or("");
        let text = entry["text"].as_str().unwrap_or("").trim();
        if text.is_empty() {
            return;
        }
        match kind {
            "boundary" => {
                let attr = entry["attribution"].as_str().unwrap_or("boundary");
                items.push(format!(
                    "  boundary [{attr}]: {}",
                    truncate(text, MAX_LINE_CHARS)
                ));
            }
            "question"
                if entry["blocking"].as_bool() == Some(true)
                    && entry["answer_entry_id"].is_null() =>
            {
                items.push(format!(
                    "  blocking question: {}",
                    truncate(text, MAX_LINE_CHARS)
                ));
            }
            _ => {}
        }
    };

    for anc in node["ancestors"].as_array().into_iter().flatten() {
        for entry in anc["entries"].as_array().into_iter().flatten() {
            push_entry(&mut items, entry);
        }
    }
    for entry in node["entries"].as_array().into_iter().flatten() {
        push_entry(&mut items, entry);
    }

    if items.is_empty() {
        return String::new();
    }

    let title = node["title"].as_str().unwrap_or("plan");
    let state = node["state"].as_str().unwrap_or("?");
    let rev = node["revision"].as_i64().unwrap_or(1);
    let mut out = format!("Plan reminder · {title} [{state}] (rev {rev})\n");
    for line in items.iter().take(MAX_REMINDER_ITEMS) {
        out.push_str(line);
        out.push('\n');
    }
    if items.len() > MAX_REMINDER_ITEMS {
        out.push_str(&format!(
            "  … (+{} more; run `sulion plan show`)\n",
            items.len() - MAX_REMINDER_ITEMS
        ));
    }
    out
}

fn emit_reminder(node: &Value, stderr: bool) {
    let text = format_reminder(node);
    if text.is_empty() {
        return;
    }
    if stderr {
        eprint!("{text}");
    } else {
        print!("{text}");
    }
}

pub(super) async fn print_attached(stderr: bool) {
    print_from_request(ControlRequest::PlanCurrent, stderr).await;
}

async fn print_from_request(request: ControlRequest, stderr: bool) {
    if let Ok(response) = call(request).await {
        if response.ok {
            if let Some(node) = response.data {
                emit_reminder(&node, stderr);
            }
        }
    }
}

fn context_request(request: &ControlRequest) -> ControlRequest {
    let node_id = match request {
        ControlRequest::PlanAttach { node_id }
        | ControlRequest::PlanMoveNode { node_id, .. }
        | ControlRequest::PlanAddDependency { node_id, .. }
        | ControlRequest::PlanRemoveDependency { node_id, .. }
        | ControlRequest::PlanSetBasis { node_id, .. } => Some(*node_id),
        ControlRequest::PlanDispatch { input } => Some(input.node_id),
        ControlRequest::PlanIntegrate { input } => Some(input.node_id),
        ControlRequest::PlanTree { node_id, .. }
        | ControlRequest::PlanShow { node_id }
        | ControlRequest::PlanHistory { node_id }
        | ControlRequest::PlanEditNode { node_id, .. }
        | ControlRequest::PlanAddEntry { node_id, .. }
        | ControlRequest::PlanRecordEvidence { node_id, .. }
        | ControlRequest::PlanDetach { node_id }
        | ControlRequest::PlanDiagramAttach { node_id, .. }
        | ControlRequest::PlanDiagramDetach { node_id, .. } => *node_id,
        ControlRequest::PlanReady { root_id }
        | ControlRequest::PlanQuestions { root_id }
        | ControlRequest::PlanWorkers { root_id } => *root_id,
        _ => None,
    };
    ControlRequest::PlanShow { node_id }
}

pub(super) async fn run(
    request: ControlRequest,
    json: bool,
    full_detail: bool,
) -> anyhow::Result<i32> {
    let context = context_request(&request);
    let confirmation = if json {
        None
    } else {
        display::plan_confirmation(&request)
    };
    let response = match call(request).await {
        Ok(response) => response,
        Err(err) => {
            eprintln!("sulion plan: {err}\nnext: sulion plan help");
            return Ok(65);
        }
    };
    if !response.ok {
        eprintln!(
            "sulion plan: {}\nnext: sulion plan tree --all",
            response
                .error
                .as_deref()
                .unwrap_or("control request failed")
        );
        print_from_request(context, true).await;
        return Ok(66);
    }

    let data = response.data.unwrap_or(Value::Null);
    let is_node_view = data.get("ancestors").is_some() && data.get("entries").is_some();
    if is_node_view {
        if json || !full_detail {
            emit_reminder(&data, json);
        }
    } else {
        print_from_request(context, json).await;
    }

    if json {
        println!("{}", serde_json::to_string_pretty(&data)?);
    } else if let Some(confirmation) = confirmation {
        if is_node_view {
            let title = data["title"].as_str().unwrap_or("node");
            let id = data["id"].as_str().unwrap_or_default();
            println!("{confirmation} · {title} ({id})");
        } else {
            println!("{confirmation}");
            print_plan_data(&data, false);
        }
    } else {
        print_plan_data(&data, full_detail);
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use uuid::Uuid;

    #[test]
    fn context_follows_explicit_targets_and_current_attachment() {
        let id = Uuid::new_v4();
        for request in [
            ControlRequest::PlanHistory { node_id: Some(id) },
            ControlRequest::PlanTree {
                node_id: Some(id),
                include_closed: false,
            },
            ControlRequest::PlanDetach { node_id: Some(id) },
            ControlRequest::PlanAttach { node_id: id },
        ] {
            assert_eq!(
                context_request(&request),
                ControlRequest::PlanShow { node_id: Some(id) }
            );
        }
        assert_eq!(
            context_request(&ControlRequest::PlanCurrent),
            ControlRequest::PlanShow { node_id: None }
        );
    }

    #[test]
    fn reminder_caps_deep_boundary_lists() {
        let entries: Vec<Value> = (0..12)
            .map(|i| {
                json!({
                    "kind": "boundary",
                    "attribution": "user_requirement",
                    "text": format!("Boundary {i}"),
                    "retired_at": null
                })
            })
            .collect();
        let node = json!({
            "title": "Leaf",
            "state": "in_progress",
            "revision": 3,
            "ancestors": [{ "title": "Root", "entries": entries }],
            "entries": []
        });
        let text = format_reminder(&node);
        assert!(text.contains("Plan reminder · Leaf [in_progress] (rev 3)"));
        assert!(text.contains("Boundary 0"));
        assert!(text.contains("Boundary 7"));
        assert!(!text.contains("Boundary 8"));
        assert!(text.contains("(+4 more; run `sulion plan show`)"));
    }
}
