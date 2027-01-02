use serde_json::Value;

use crate::correlate::ControlRequest;
use crate::plans::NodeKind;

fn short_id(raw: &str) -> &str {
    raw.get(..8).unwrap_or(raw)
}

fn state_badge(node: &Value) -> String {
    let state = node["state"].as_str().unwrap_or("?");
    if node["kind"].as_str() == Some("capability") {
        format!("cap:{state}")
    } else {
        state.to_string()
    }
}

pub(super) fn plan_confirmation(request: &ControlRequest) -> Option<String> {
    let message = match request {
        ControlRequest::PlanCreateNode { input } => match input.kind {
            NodeKind::Capability => format!("Created capability '{}'", input.title),
            NodeKind::Task => format!("Created node '{}'", input.title),
        },
        ControlRequest::PlanEditNode { input, .. } => match input.state {
            Some(state) => format!("Updated node (state={state})"),
            None => "Updated node".into(),
        },
        ControlRequest::PlanMoveNode { .. } => "Moved node".into(),
        ControlRequest::PlanAddDependency { .. } => "Added dependency".into(),
        ControlRequest::PlanRemoveDependency { .. } => "Removed dependency".into(),
        ControlRequest::PlanAddEntry { input, .. } => format!("Added {} entry", input.kind),
        ControlRequest::PlanEditEntry { .. } => "Updated entry".into(),
        ControlRequest::PlanRetireEntry { .. } => "Retired entry".into(),
        ControlRequest::PlanSetBasis { entry_ids, .. } => {
            format!("Updated basis ({} entries)", entry_ids.len())
        }
        ControlRequest::PlanRecordEvidence { .. } => "Recorded evidence".into(),
        ControlRequest::PlanPatch { input } => {
            format!("Applied {} patch operation(s)", input.operations.len())
        }
        ControlRequest::PlanAttach { .. } => "Attached to node".into(),
        ControlRequest::PlanDetach { .. } => "Detached from node".into(),
        ControlRequest::PlanDiagramAttach { .. } => "Attached diagram".into(),
        ControlRequest::PlanDiagramDetach { .. } => "Detached diagram".into(),
        ControlRequest::PlanDispatch { input } => {
            format!("Dispatched {} worker", input.agent)
        }
        ControlRequest::PlanWorkerInterrupt { pty_id } => {
            format!("Sent interrupt to worker {}", short_id(&pty_id.to_string()))
        }
        ControlRequest::PlanIntegrate { .. } => "Integrated worker branch".into(),
        _ => return None,
    };
    Some(message)
}

pub(crate) fn print_plan_data(data: &Value, full_detail: bool) {
    if data.is_null() {
        return;
    }

    // DispatchResult
    if data.get("pty_id").is_some()
        && data.get("branch_name").is_some()
        && data.get("agent").is_some()
        && data.get("node_id").is_some()
        && data.get("state").is_none()
    {
        println!(
            "Dispatched {} worker {} for node {} on branch {} (workspace {})",
            data["agent"].as_str().unwrap_or("?"),
            data["pty_id"].as_str().unwrap_or("?"),
            short_id(data["node_id"].as_str().unwrap_or("")),
            data["branch_name"].as_str().unwrap_or("?"),
            short_id(data["workspace_id"].as_str().unwrap_or("")),
        );
        return;
    }

    // IntegrateResult
    if data.get("merged_branch").is_some() && data.get("merge_commit").is_some() {
        println!(
            "Integrated {} -> {} ({}) · node {} [{}]{}",
            data["merged_branch"].as_str().unwrap_or("?"),
            data["target_branch"].as_str().unwrap_or("?"),
            short_id(data["merge_commit"].as_str().unwrap_or("")),
            short_id(data["node_id"].as_str().unwrap_or("")),
            data["node_state"].as_str().unwrap_or("done"),
            if data["workspace_deleted"].as_bool() == Some(true) {
                " · worktree cleaned up"
            } else {
                ""
            },
        );
        return;
    }

    // WorkerStatusView
    if let Some(session) = data.get("session") {
        print_worker_status(session, data);
        return;
    }

    // PlanPatchResult
    if data.get("applied").is_some() && data.get("touched_node_ids").is_some() {
        print_patch_result(data);
        return;
    }

    // Single PlanEntryView
    if data.get("kind").is_some() && data.get("node_id").is_some() && data.get("text").is_some() {
        print_entry(data, "");
        return;
    }

    // Single PlanEvidenceView
    if data.get("observation").is_some() && data.get("node_revision").is_some() {
        println!(
            "Evidence {} (rev {}): {}{}",
            short_id(data["id"].as_str().unwrap_or("")),
            data["node_revision"].as_i64().unwrap_or(1),
            data["observation"].as_str().unwrap_or(""),
            data["reference"]
                .as_str()
                .map(|r| format!(" [{r}]"))
                .unwrap_or_default()
        );
        return;
    }

    // Arrays: tree, ready, questions, history, workers
    if let Some(items) = data.as_array() {
        print_array(items);
        return;
    }

    // Full PlanNodeView
    if data.get("ancestors").is_some() && data.get("entries").is_some() {
        print_node_view(data, full_detail);
        return;
    }

    println!(
        "{}",
        serde_json::to_string_pretty(data).unwrap_or_else(|_| data.to_string())
    );
}

fn print_worker_status(session: &Value, data: &Value) {
    print_worker_session(session);
    if let Some(activity) = data.get("activity").filter(|v| !v.is_null()) {
        println!(
            "  activity: {}{}",
            activity["state"].as_str().unwrap_or("unknown"),
            activity["summary"]
                .as_str()
                .map(|s| format!(" — {s}"))
                .unwrap_or_default()
        );
    }
    if let Some(turn) = data.get("latest_turn").filter(|v| !v.is_null()) {
        println!(
            "  latest turn #{}: {}",
            turn["id"].as_i64().unwrap_or_default(),
            turn["preview"].as_str().unwrap_or("")
        );
    }
    if let Some(ops) = data["operations"].as_array().filter(|a| !a.is_empty()) {
        println!("  recent operations ({}):", ops.len());
        for op in ops.iter().take(10) {
            println!(
                "    - {} {}{}",
                op["name"].as_str().unwrap_or("op"),
                op["command"].as_str().unwrap_or(""),
                if op["failed"].as_bool() == Some(true) {
                    " [failed]"
                } else if op["is_pending"].as_bool() == Some(true) {
                    " [pending]"
                } else {
                    ""
                }
            );
        }
    }
}

fn print_patch_result(data: &Value) {
    println!(
        "Applied {} operation(s), touched {} node(s).",
        data["applied"].as_u64().unwrap_or_default(),
        data["touched_node_ids"]
            .as_array()
            .map(Vec::len)
            .unwrap_or_default()
    );
    if let Some(nodes) = data["nodes"].as_array() {
        for node in nodes {
            println!(
                "  {} [{}] {} (rev {})",
                short_id(node["id"].as_str().unwrap_or("")),
                state_badge(node),
                node["title"].as_str().unwrap_or(""),
                node["revision"].as_i64().unwrap_or(1),
            );
        }
    }
}

fn print_array(items: &[Value]) {
    if items.is_empty() {
        println!("(none)");
        return;
    }
    let first = &items[0];

    if first.get("event_type").is_some() {
        print_events(items);
    } else if first.get("entry").is_some() && first.get("node_title").is_some() {
        print_open_questions(items);
    } else if first.get("pty_id").is_some() && first.get("repo").is_some() {
        for worker in items {
            print_worker_session(worker);
        }
    } else if first.get("depth").is_some() && first.get("root_id").is_some() {
        print_tree_nodes(items);
    } else {
        print_node_summaries(items);
    }
}

fn print_events(items: &[Value]) {
    for event in items {
        let transition = match (event["from_state"].as_str(), event["to_state"].as_str()) {
            (Some(from), Some(to)) => format!(" ({from} -> {to})"),
            (None, Some(to)) => format!(" (-> {to})"),
            _ => String::new(),
        };
        let note = event["note"]
            .as_str()
            .map(|n| format!(" — {n}"))
            .unwrap_or_default();
        let rev = event["node_revision"]
            .as_i64()
            .map(|r| format!(" [rev {r}]"))
            .unwrap_or_default();
        println!(
            "{} {}{}{}{}",
            event["created_at"].as_str().unwrap_or(""),
            event["event_type"].as_str().unwrap_or("event"),
            transition,
            rev,
            note
        );
        if let (Some(from), Some(to)) = (event["from_title"].as_str(), event["to_title"].as_str()) {
            println!("  renamed \"{from}\" -> \"{to}\"");
        }
    }
}

fn print_open_questions(items: &[Value]) {
    for item in items {
        let entry = &item["entry"];
        let mut trail: Vec<&str> = item["ancestor_titles"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        if let Some(title) = item["node_title"].as_str() {
            trail.push(title);
        }
        let badge = if entry["blocking"].as_bool() == Some(true) {
            "blocking"
        } else {
            "non-blocking"
        };
        println!(
            "{} [{}] {} — {}",
            entry["id"].as_str().unwrap_or(""),
            badge,
            entry["text"].as_str().unwrap_or(""),
            trail.join(" > ")
        );
    }
}

fn print_tree_nodes(items: &[Value]) {
    for node in items {
        let depth = node["depth"].as_i64().unwrap_or_default().max(0) as usize;
        let is_leaf = node["is_leaf"].as_bool().unwrap_or(true);
        let is_cap = node["kind"].as_str() == Some("capability");
        let progress = if !is_leaf || is_cap {
            let done = node["done_leaves"].as_i64().unwrap_or_default();
            let total = node["total_leaves"].as_i64().unwrap_or_default();
            let blocked = node["blocked_leaves"].as_i64().unwrap_or_default();
            if blocked > 0 {
                format!(" ({done}/{total} done, {blocked} blocked)")
            } else {
                format!(" ({done}/{total} done)")
            }
        } else {
            String::new()
        };
        let role = node["assigned_role"]
            .as_str()
            .map(|r| format!(" @{r}"))
            .unwrap_or_default();
        let size = node["size"]
            .as_str()
            .map(|s| format!(" [{s}]"))
            .unwrap_or_default();
        let q = match node["open_questions"].as_i64().unwrap_or_default() {
            0 => String::new(),
            n => format!(" ?{n}"),
        };
        let worker = node
            .get("active_worker")
            .filter(|v| !v.is_null())
            .map(|w| format!(" [worker:{}]", w["agent"].as_str().unwrap_or("active")))
            .unwrap_or_default();
        let attached = if worker.is_empty()
            && node["attached_pty_ids"]
                .as_array()
                .is_some_and(|a| !a.is_empty())
        {
            " *"
        } else {
            ""
        };
        println!(
            "{}{} [{}] {}{}{}{}{}{}",
            "  ".repeat(depth),
            short_id(node["id"].as_str().unwrap_or("")),
            state_badge(node),
            node["title"].as_str().unwrap_or(""),
            size,
            role,
            progress,
            q,
            if !worker.is_empty() {
                worker.as_str()
            } else {
                attached
            }
        );
    }
}

fn print_node_summaries(items: &[Value]) {
    for (idx, node) in items.iter().enumerate() {
        let role = node["assigned_role"]
            .as_str()
            .map(|r| format!(" @{r}"))
            .unwrap_or_default();
        let size = node["size"]
            .as_str()
            .map(|s| format!(" [{s}]"))
            .unwrap_or_default();
        println!(
            "#{} {} [{}] {}{}{}",
            idx + 1,
            short_id(node["id"].as_str().unwrap_or("")),
            state_badge(node),
            node["title"].as_str().unwrap_or(""),
            size,
            role,
        );
    }
}

fn print_worker_session(worker: &Value) {
    let branch = worker["branch_name"]
        .as_str()
        .map(|b| format!(" branch={b}"))
        .unwrap_or_default();
    let role = worker["role"]
        .as_str()
        .map(|r| format!(" @{r}"))
        .unwrap_or_default();
    let node_desc = worker["node_title"]
        .as_str()
        .map(|t| {
            format!(
                " node={} ({t})",
                short_id(worker["node_id"].as_str().unwrap_or(""))
            )
        })
        .unwrap_or_default();
    let exit = worker["exit_code"]
        .as_i64()
        .map(|c| format!(" exit={c}"))
        .unwrap_or_default();
    println!(
        "{} [{}] {}{}{}{}{}",
        worker["pty_id"].as_str().unwrap_or(""),
        worker["state"].as_str().unwrap_or("?"),
        worker["agent"].as_str().unwrap_or("agent"),
        role,
        node_desc,
        branch,
        exit,
    );
}

fn print_node_view(node: &Value, full_detail: bool) {
    print_node_header(node);
    if !full_detail {
        return;
    }

    if let Some(body) = node["body"].as_str().filter(|s| !s.is_empty()) {
        println!("\n{body}");
    }
    if let Some(acc) = node["acceptance"].as_str().filter(|s| !s.is_empty()) {
        println!("\nAcceptance:\n{acc}");
    }

    print_node_entries(node);
    print_node_basis(node);
    print_node_relations(node);
    print_node_children(node);
    print_node_evidence(node);
}

fn print_node_header(node: &Value) {
    if let Some(ancestors) = node["ancestors"].as_array().filter(|a| !a.is_empty()) {
        let trail: Vec<&str> = ancestors
            .iter()
            .filter_map(|a| a["title"].as_str())
            .chain(std::iter::once(node["title"].as_str().unwrap_or("")))
            .collect();
        println!("Path: {}", trail.join(" > "));
    }

    let role = node["assigned_role"]
        .as_str()
        .map(|r| format!(" @{r}"))
        .unwrap_or_default();
    let size = node["size"]
        .as_str()
        .map(|s| format!(" size={s}"))
        .unwrap_or_default();
    let flags = [
        node["dispatchable"]
            .as_bool()
            .filter(|b| *b)
            .map(|_| "dispatchable"),
        node["needs_review"]
            .as_bool()
            .filter(|b| *b)
            .map(|_| "NEEDS REVIEW"),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(", ");
    let flag_suffix = if flags.is_empty() {
        String::new()
    } else {
        format!(" ({flags})")
    };

    println!(
        "{} [{}] {} (rev {}{}{}{})",
        node["id"].as_str().unwrap_or(""),
        state_badge(node),
        node["title"].as_str().unwrap_or(""),
        node["revision"].as_i64().unwrap_or(1),
        size,
        role,
        flag_suffix,
    );
    if let Some(url) = node["url"].as_str() {
        println!("  {url}");
    }
    if let Some(reason) = node["blocked_reason"].as_str().filter(|s| !s.is_empty()) {
        println!("  Blocked: {reason}");
    }
    if let Some(wt) = node.get("worktree").filter(|v| !v.is_null()) {
        println!(
            "  Worktree: {} ({}) [{}]",
            wt["branch_name"].as_str().unwrap_or("detached"),
            wt["path"].as_str().unwrap_or(""),
            wt["state"].as_str().unwrap_or("active"),
        );
    }
}

fn print_node_entries(node: &Value) {
    let inherited: Vec<(&str, &Value)> = node["ancestors"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|anc| {
            let title = anc["title"].as_str().unwrap_or("");
            anc["entries"]
                .as_array()
                .into_iter()
                .flatten()
                .map(move |e| (title, e))
        })
        .collect();
    if !inherited.is_empty() {
        println!("\nInherited guidance:");
        for (anc_title, entry) in inherited {
            print_entry(entry, &format!("  [{anc_title}] "));
        }
    }

    let own_entries: Vec<&Value> = node["entries"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|e| e["retired_at"].is_null())
        .collect();
    if !own_entries.is_empty() {
        println!("\nEntries:");
        for entry in own_entries {
            print_entry(entry, "  ");
        }
    }
}

fn print_node_basis(node: &Value) {
    let Some(basis) = node["basis"].as_array().filter(|a| !a.is_empty()) else {
        return;
    };
    println!("\nBasis:");
    for b in basis {
        let status = if b["stale"].as_bool() == Some(true) {
            if b["retired"].as_bool() == Some(true) {
                " [STALE: retired]"
            } else {
                " [STALE: edited]"
            }
        } else {
            ""
        };
        println!(
            "  {} [{}] {} (rev {}/{}){}",
            short_id(b["entry_id"].as_str().unwrap_or("")),
            b["kind"].as_str().unwrap_or(""),
            b["text"].as_str().unwrap_or(""),
            b["recorded_revision"].as_i64().unwrap_or(1),
            b["current_revision"].as_i64().unwrap_or(1),
            status
        );
    }
}

fn print_node_relations(node: &Value) {
    if let Some(deps) = node["dependencies"].as_array().filter(|a| !a.is_empty()) {
        println!("\nDepends on:");
        for dep in deps {
            println!(
                "  {} [{}] {}",
                short_id(dep["node_id"].as_str().unwrap_or("")),
                state_badge(dep),
                dep["title"].as_str().unwrap_or("")
            );
        }
    }
    if let Some(deps) = node["dependents"].as_array().filter(|a| !a.is_empty()) {
        println!("\nBlocks:");
        for dep in deps {
            println!(
                "  {} [{}] {}",
                short_id(dep["node_id"].as_str().unwrap_or("")),
                state_badge(dep),
                dep["title"].as_str().unwrap_or("")
            );
        }
    }
    if let Some(diagrams) = node["diagrams"].as_array().filter(|a| !a.is_empty()) {
        println!("\nDiagrams:");
        for d in diagrams {
            println!(
                "  {} · {}",
                d["title"].as_str().unwrap_or(""),
                d["url"].as_str().unwrap_or("")
            );
        }
    }
}

fn print_node_children(node: &Value) {
    let Some(children) = node["children"].as_array().filter(|a| !a.is_empty()) else {
        return;
    };
    println!("\nChildren:");
    for child in children {
        let is_leaf = child["is_leaf"].as_bool().unwrap_or(true);
        let is_cap = child["kind"].as_str() == Some("capability");
        let progress = if !is_leaf || is_cap {
            format!(
                " ({}/{} done)",
                child["done_leaves"].as_i64().unwrap_or_default(),
                child["total_leaves"].as_i64().unwrap_or_default()
            )
        } else {
            String::new()
        };
        let role = child["assigned_role"]
            .as_str()
            .map(|r| format!(" @{r}"))
            .unwrap_or_default();
        println!(
            "  {}. {} [{}] {}{}{}",
            child["position"].as_i64().unwrap_or_default(),
            short_id(child["id"].as_str().unwrap_or("")),
            state_badge(child),
            child["title"].as_str().unwrap_or(""),
            role,
            progress,
        );
    }
}

fn print_node_evidence(node: &Value) {
    let Some(evidence) = node["evidence"].as_array().filter(|a| !a.is_empty()) else {
        return;
    };
    println!("\nEvidence:");
    for ev in evidence.iter().take(10) {
        println!(
            "  - [rev {}] {}{}",
            ev["node_revision"].as_i64().unwrap_or(1),
            ev["observation"].as_str().unwrap_or(""),
            ev["reference"]
                .as_str()
                .map(|r| format!(" ({r})"))
                .unwrap_or_default()
        );
    }
}

fn print_entry(entry: &Value, prefix: &str) {
    let kind = entry["kind"].as_str().unwrap_or("entry");
    let mut tags = Vec::new();
    if let Some(attr) = entry["attribution"].as_str() {
        tags.push(attr);
    }
    if entry["provisional"].as_bool() == Some(true) {
        tags.push("provisional");
    }
    if kind == "question" {
        if entry["answer_entry_id"].is_null() {
            if entry["blocking"].as_bool() == Some(true) {
                tags.push("blocking");
            } else {
                tags.push("open");
            }
        } else {
            tags.push("answered");
        }
    }
    let tag_str = if tags.is_empty() {
        String::new()
    } else {
        format!(" ({})", tags.join(", "))
    };
    println!(
        "{}{} [{kind}{tag_str}] {}",
        prefix,
        short_id(entry["id"].as_str().unwrap_or("")),
        entry["text"].as_str().unwrap_or("")
    );
    if let Some(rationale) = entry["rationale"].as_str().filter(|s| !s.is_empty()) {
        println!("{prefix}  rationale: {rationale}");
    }
    if let Some(source) = entry["source"].as_str().filter(|s| !s.is_empty()) {
        println!("{prefix}  source: {source}");
    }
}
