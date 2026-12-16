use serde_json::Value;

pub(super) fn print_formatted(command: &str, data: &Value, json: bool) -> anyhow::Result<()> {
    if json {
        println!("{}", serde_json::to_string_pretty(data)?);
        return Ok(());
    }
    match command {
        "recall" => print_recall(data),
        "leads" => print_leads(data),
        "search" => print_memory_list(data),
        "get" | "create" | "revise" | "link" => print_memory(data),
        "reflect" if data["scheduled"] == true => println!("Brain reflection scheduled"),
        "reflect" => print_reflect(data),
        _ => println!("{}", serde_json::to_string_pretty(data)?),
    }
    Ok(())
}

fn print_recall(data: &Value) {
    let mandatory = data["mandatory"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let relevant = data["relevant"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    if let Some(event_id) = data["recall_event_id"].as_str() {
        println!("Recall event: {event_id}");
    }
    if mandatory.is_empty() && relevant.is_empty() {
        println!("No effective Brain memories matched this context.");
        return;
    }
    if !mandatory.is_empty() {
        println!("\nMANDATORY ({}):", mandatory.len());
        for item in mandatory {
            print_memory_line(item);
        }
    }
    if !relevant.is_empty() {
        println!("\nRELEVANT ({}):", relevant.len());
        for item in relevant {
            print_memory_line(item);
        }
    }
}

fn print_memory_line(item: &Value) {
    let id = item["memory_id"].as_str().unwrap_or("?");
    let rev = item["revision"].as_i64().unwrap_or(0);
    let kind = item["kind"].as_str().unwrap_or("?");
    let auth = item["authority"].as_str().unwrap_or("?");
    let scope = item["repository"]
        .as_str()
        .map(|r| format!("repo:{r}"))
        .or_else(|| {
            item["collection_id"]
                .as_str()
                .map(|c| format!("collection:{c}"))
        })
        .unwrap_or_else(|| "global".to_owned());
    let title = item["title"].as_str().unwrap_or("");
    let body = item["body"].as_str().unwrap_or("");
    let score = item["score"]
        .as_f64()
        .map(|s| format!(" score={s:.2}"))
        .unwrap_or_default();
    let conflicts = item["conflicts"].as_array().map(|a| a.len()).unwrap_or(0);
    let conflict_note = if conflicts > 0 {
        format!(" [CONFLICTS: {conflicts}]")
    } else {
        String::new()
    };
    println!("- [{kind}/{auth} {scope}{score}] {title}{conflict_note}");
    println!("  id: {id} rev {rev}");
    println!("  {body}");
}

fn print_memory_list(data: &Value) {
    let items = data.as_array().map(Vec::as_slice).unwrap_or(&[]);
    if items.is_empty() {
        println!("No matching Brain memories.");
        return;
    }
    for item in items {
        print_memory_line(item);
    }
}

fn print_memory(data: &Value) {
    print_memory_line(data);
    if let Some(evidence) = data["evidence"].as_array() {
        if !evidence.is_empty() {
            println!("  evidence ({}):", evidence.len());
            for ev in evidence {
                let role = ev["role"].as_str().unwrap_or("?");
                let kind = ev["source_kind"].as_str().unwrap_or("?");
                let avail = ev["availability"].as_str().unwrap_or("?");
                let sid = ev["source_id"].as_str().unwrap_or("-");
                println!("    - {role} {kind} ({avail}) {sid}");
            }
        }
    }
    if let Some(relations) = data["relations"].as_array() {
        if !relations.is_empty() {
            println!("  relations ({}):", relations.len());
            for rel in relations {
                let kind = rel["kind"].as_str().unwrap_or("?");
                let tid = rel["target_id"].as_str().unwrap_or("?");
                let trev = rel["target_revision"].as_i64().unwrap_or(0);
                println!("    - {kind} -> {tid} rev {trev}");
            }
        }
    }
}

fn print_leads(data: &Value) {
    let followups = data["user_followups"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let plans = data["plan_changes"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let deploys = data["deployments"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let inquiries = data["open_inquiries"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    println!(
        "Activity leads: {} follow-ups/errors, {} plan changes, {} deployments, {} open inquiries",
        followups.len(),
        plans.len(),
        deploys.len(),
        inquiries.len()
    );
    for f in followups.iter().take(10) {
        println!(
            "  [turn] {} {} turn={} (#{} errs={}) {}",
            f["repository"].as_str().unwrap_or("?"),
            f["session_uuid"].as_str().unwrap_or("?"),
            f["turn_id"].as_i64().unwrap_or(0),
            f["turn_number"].as_i64().unwrap_or(0),
            f["error_operation_count"].as_i64().unwrap_or(0),
            f["preview"].as_str().unwrap_or("").replace('\n', " ")
        );
    }
    for p in plans.iter().take(10) {
        println!(
            "  [plan] {} {} event={} ({}/{}) {}",
            p["repository"].as_str().unwrap_or("?"),
            p["plan_title"].as_str().unwrap_or("?"),
            p["event_id"].as_i64().unwrap_or(0),
            p["event_type"].as_str().unwrap_or("?"),
            p["actor_kind"].as_str().unwrap_or("?"),
            p["note"].as_str().unwrap_or("").replace('\n', " ")
        );
    }
    for d in deploys.iter().take(10) {
        println!(
            "  [deploy] {} {} outcome={} rework={:?}",
            d["repository"].as_str().unwrap_or("?"),
            d["revision"].as_str().unwrap_or("?"),
            d["outcome"].as_str().unwrap_or("?"),
            d["rework"].as_bool()
        );
    }
    for q in inquiries.iter().take(10) {
        println!(
            "  [inquiry] {} [{}/{}] {}",
            q["id"].as_str().unwrap_or("?"),
            q["priority"].as_str().unwrap_or("?"),
            q["status"].as_str().unwrap_or("?"),
            q["question"].as_str().unwrap_or("")
        );
    }
}

fn print_reflect(data: &Value) {
    let job_id = data["job_id"].as_i64().unwrap_or(0);
    let session = data["cognition_session_uuid"].as_str().unwrap_or("?");
    if let Some(memories) = data["memories_written"].as_i64() {
        println!(
            "Brain reflection completed (job #{job_id}, session {session}): \
             {} memories, {} episodes, {} inquiries, {} turns / {} plan events / {} deployments reviewed (backfill_complete={})",
            memories,
            data["episodes_written"].as_i64().unwrap_or(0),
            data["inquiries_opened"].as_i64().unwrap_or(0),
            data["turns_reviewed"].as_i64().unwrap_or(0),
            data["plan_events_reviewed"].as_i64().unwrap_or(0),
            data["deployments_reviewed"].as_i64().unwrap_or(0),
            data["backfill_complete"].as_bool().unwrap_or(false),
        );
    } else {
        println!("Brain reflection started in background (job #{job_id}, session {session})");
    }
}
