use super::*;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use sulion::node_protocol::client::{self, NodeClientConfig};
use tokio::io::AsyncWriteExt;

async fn cli(root: &Path, pty: Option<&str>, args: &[&str], input: Value) -> Result<Value, String> {
    let mut cmd = tokio::process::Command::new(root.join("sulion"));
    cmd.env_clear()
        .env("SULION_CORRELATE_SOCK", root.join("fixture.sock"));
    if let Some(id) = pty {
        cmd.env("SULION_PTY_ID", id);
    }
    let mut child = cmd
        .args(args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    if !input.is_null() {
        child
            .stdin
            .take()
            .unwrap()
            .write_all(
                input
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| input.to_string())
                    .as_bytes(),
            )
            .await
            .unwrap();
    }
    let output = child.wait_with_output().await.unwrap();
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into_owned());
    }
    Ok(serde_json::from_slice(&output.stdout).unwrap())
}

async fn project(root: &Path, cmd: &str, target: &str, input: Value) -> Value {
    cli(
        root,
        None,
        &["project", "--tenant", "testament", cmd, target],
        input,
    )
    .await
    .unwrap()
}

async fn wait_for(root: &Path, id: &str, finished: bool) -> Value {
    for _ in 0..80 {
        let status = project(root, "status", id, Value::Null).await;
        if status["state"] == "dead" || (!finished && status["session_uuid"].is_string()) {
            return status;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!(
        "session did not reach expected state: {:?}",
        std::fs::read_to_string(root.join(format!("{id}.err")))
    );
}

#[tokio::test]
async fn controller_project_sessions_and_role_handoffs_over_paired_node() {
    let pool = fresh_pool().await;
    let (base, state) = start_server(pool.clone()).await;
    let key = generate_keypair();
    pair_and_approve(&base, &state.node_control, &key).await;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir(root.join("game")).unwrap();
    std::fs::create_dir(root.join("sessions")).unwrap();
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_sulion"), root.join("sulion")).unwrap();
    std::fs::write(root.join("fixture"), include_str!("fixture.sh")).unwrap();
    std::fs::set_permissions(root.join("fixture"), std::fs::Permissions::from_mode(0o700)).unwrap();
    let (link, events) = common::in_process_devenv().await;
    let runtime = NodeRuntime::new(
        DEDICATED_NODE_ID,
        Uuid::new_v4(),
        pool.clone(),
        root.to_owned(),
        root.join("workspaces"),
        link,
        events,
    );
    let config = NodeClientConfig {
        control_url: format!("{}/ws/nodes", base.replacen("http:", "ws:", 1)),
        node_id: DEDICATED_NODE_ID,
        private_key_path: root.join("unused"),
    };
    let (tx, rx) = tokio::sync::mpsc::channel(16);
    let client = tokio::spawn(client::run_with_key(config, runtime, Arc::new(key), rx));
    let socket = root.join("fixture.sock");
    let server = tokio::spawn(sulion::correlate::run_with_projects(
        pool.clone(),
        socket.clone(),
        sulion::project::Link::Remote(tx),
    ));
    for _ in 0..100 {
        if socket.exists() && state.node_control.is_connected(DEDICATED_NODE_ID).await {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(state.node_control.is_connected(DEDICATED_NODE_ID).await);
    let task = |agent: &str, role: &str| {
        json!({
            "agent": agent,
            "role": role,
            "instructions": "Use a single 'quoted' value",
            "assignment": "Read $(touch injected)"
        })
    };
    let invalid = cli(
        root,
        None,
        &["project", "--tenant", "personal", "launch", "game"],
        task("claude", "designer"),
    )
    .await;
    assert!(invalid.unwrap_err().contains("project tenant"));
    let first = project(root, "launch", "game", task("claude", "designer")).await;
    let id = first["id"].as_str().unwrap();
    let status = wait_for(root, id, true).await;
    assert_eq!(
        status["exit_code"],
        0,
        "{:?}",
        std::fs::read_to_string(root.join(format!("{id}.err")))
    );
    assert_eq!(status["role"], "designer");
    check_vision(root, id).await;
    let messages = project(root, "messages", "game", Value::Null).await;
    assert_eq!(messages[0]["sender_role"], "designer");
    assert_eq!(messages[0]["sender_id"], id);
    assert_eq!(messages[0]["tenant"], "testament");
    let deferred: Value =
        serde_json::from_slice(&std::fs::read(root.join("deferred.json")).unwrap()).unwrap();
    assert!(deferred.get("engine").is_none());
    let before = project(root, "list", "game", Value::Null).await;
    assert_eq!(before["sessions"][0]["id"], id);
    assert_eq!(before["assignments"][0]["role"], "engine");
    assert_eq!(before["assignments"][0]["status"], "pending");
    let pace = project(root, "velocity", "game", Value::Null).await;
    assert_eq!(pace["engine"]["ready"], 1);
    assert!(pace["engine"].get("session_seconds").is_none());
    assert_eq!(pace["engine"]["completed"], 0);
    assert!(pace["engine"]["completed_per_busy_hour"].is_null());
    assert!(pace.get("designer").is_none());
    assert_eq!(
        cli(root, None, &["project", "list", "game"], Value::Null)
            .await
            .unwrap(),
        json!({"sessions":[],"assignments":[]})
    );
    let phase = &before["assignments"][0]["phase_id"];
    let mut assigned = task("codex", "engine");
    assigned["phase_id"] = phase.clone();
    let mut wrong_role = assigned.clone();
    wrong_role["role"] = json!("designer");
    let launch = ["project", "--tenant", "testament", "launch", "game"];
    assert!(cli(root, None, &launch, wrong_role).await.is_err());
    let second = project(root, "launch", "game", assigned.clone()).await;
    let id = second["id"].as_str().unwrap();
    let status = wait_for(root, id, false).await;
    assert_eq!(
        status["state"],
        "live",
        "{:?}",
        std::fs::read_to_string(root.join(format!("{id}.err")))
    );
    assert!(status["session_uuid"].is_string());
    assert_eq!(&status["phase_id"], phase);
    let shared = cli(root, Some(id), &["project", "vision", "game"], Value::Null)
        .await
        .unwrap();
    assert_eq!(shared["revision"], 4);
    assert_eq!(shared["author_role"], "designer");
    let window = cli(
        root,
        Some(id),
        &["project", "velocity", "game", "--hours", "8"],
        Value::Null,
    )
    .await
    .unwrap();
    assert!(window["engine"]["session_seconds"].as_f64().unwrap() > 0.0);
    assert_eq!(window["engine"]["busy_seconds"], 0.0);
    assert!(window["designer"]["session_seconds"].as_f64().unwrap() > 0.0);
    let err = cli(
        root,
        Some(id),
        &["plan", "rollover", "--to", "Backlog", "--phases", "1"],
        Value::Null,
    )
    .await
    .unwrap_err();
    assert!(err.contains("live session"), "{err}");
    let attached: Value =
        serde_json::from_slice(&std::fs::read(root.join("attached.json")).unwrap()).unwrap();
    assert_eq!(&attached["phases"][0]["id"], phase);
    assert_eq!(attached["phases"][0]["status"], "in_progress");
    assert_eq!(attached["phases"][0]["assigned_role"], "engine");
    assert!(cli(root, None, &launch, assigned).await.is_err());
    assert!(cli(
        root,
        Some(id),
        &["plan", "phase", "assign", "1", "designer", "--json"],
        Value::Null
    )
    .await
    .is_err());
    let session: Uuid = status["session_uuid"].as_str().unwrap().parse().unwrap();
    sqlx::query("INSERT INTO timeline_turns(session_uuid,turn_id,turn_ord,preview,start_timestamp,end_timestamp,duration_ms,event_count,operation_count,thinking_count,markdown)
        VALUES($1,1,1,'test',now(),now(),0,1,1,0,'')").bind(session).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO timeline_operations(session_uuid,turn_id,operation_ord,pair_id,name,input,is_error)
        VALUES($1,1,1,'sample','bash',$2,true)").bind(session).bind(json!({"cmd":"npm test"})).execute(&pool).await.unwrap();
    let details = project(root, "status", id, Value::Null).await;
    assert_eq!(details["operations"][0]["command"], "npm test");
    assert_eq!(details["operations"][0]["failed"], true);
    let inbox = cli(root, Some(id), &["message", "inbox"], Value::Null)
        .await
        .unwrap();
    assert_eq!(inbox, messages);
    assert_eq!(
        cli(
            root,
            Some(id),
            &["project", "messages", "game"],
            Value::Null
        )
        .await
        .unwrap(),
        messages
    );
    assert_eq!(
        cli(root, None, &["project", "messages", "game"], Value::Null)
            .await
            .unwrap(),
        json!([])
    );
    assert!(cli(root, None, &["project", "status", id], Value::Null)
        .await
        .is_err());
    assert_eq!(
        cli(
            root,
            Some(id),
            &["message", "list", "--all-tenants"],
            Value::Null
        )
        .await
        .unwrap(),
        messages
    );
    assert_eq!(
        project(root, "messages", "other", Value::Null).await,
        json!([])
    );
    assert_eq!(inbox[0]["body"], "handoff");
    let cursor = inbox[0]["id"].to_string();
    for flags in [&["--tenant", "personal"][..], &["--after", &cursor]] {
        let args = [&["message", "list"][..], flags].concat();
        assert_eq!(
            cli(root, Some(id), &args, Value::Null).await.unwrap(),
            json!([])
        );
    }
    assert!(cli(
        root,
        Some(id),
        &["message", "send", "designer", "bad", "--tenant", "personal"],
        Value::Null
    )
    .await
    .is_err());
    let personal: i64 = sqlx::query_scalar("SELECT count(*) FROM visible_sessions('personal')")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(personal, 0);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM visible_sessions('testament')")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 2);
    assert!(!root.join("game/injected").exists());
    project(root, "interrupt", id, Value::Null).await;
    assert_eq!(wait_for(root, id, true).await["state"], "dead");
    let after = project(root, "list", "game", Value::Null).await;
    assert_eq!(&after["sessions"][0]["phase_id"], phase);
    assert_eq!(after["assignments"][0]["status"], "in_progress");
    let velocity = ["project", "velocity", "game"];
    let pace = cli(root, Some(id), &velocity, Value::Null).await.unwrap();
    assert_eq!(pace["engine"]["ready"], 0);
    assert_eq!(pace["engine"]["completed"], 0);
    assert_eq!(
        cli(root, None, &velocity, Value::Null).await.unwrap(),
        json!({})
    );
    assert_eq!(
        project(root, "velocity", "other", Value::Null).await,
        json!({})
    );

    // Both fixture shells have exited. Seed a pending retry for another role.
    sqlx::query("UPDATE plan_phases SET status='pending',assigned_role='designer' WHERE id=$1")
        .bind(Uuid::parse_str(phase.as_str().unwrap()).unwrap())
        .execute(&pool)
        .await
        .unwrap();
    let mut retry = task("codex", "designer");
    retry["phase_id"] = phase.clone();
    let retried = project(root, "launch", "game", retry).await;
    let retry_id = retried["id"].as_str().unwrap();
    wait_for(root, retry_id, false).await;
    cli(
        root,
        Some(retry_id),
        &["plan", "phase", "set", "1", "completed", "--json"],
        Value::Null,
    )
    .await
    .unwrap();
    let live = project(root, "velocity", "game", Value::Null).await;
    assert_eq!(live["engine"]["completed"], 0);
    assert!(live.get("designer").is_none());
    project(root, "interrupt", retry_id, Value::Null).await;
    wait_for(root, retry_id, true).await;
    sqlx::query(
        "UPDATE pty_sessions SET ended_at=created_at+interval '10 minutes' WHERE id IN ($1,$2)",
    )
    .bind(Uuid::parse_str(id).unwrap())
    .bind(Uuid::parse_str(retry_id).unwrap())
    .execute(&pool)
    .await
    .unwrap();
    let pace = project(root, "velocity", "game", Value::Null).await;
    assert_eq!(pace["engine"]["completed"], 0);
    assert_eq!(pace["engine"]["busy_seconds"].as_f64(), Some(600.0));
    assert_eq!(pace["designer"]["completed"], 1);
    assert_eq!(
        pace["designer"]["completed_per_busy_hour"].as_f64(),
        Some(6.0)
    );
    check_window(&pool, root, id).await;
    server.abort();
    client.abort();
}

async fn check_vision(root: &Path, id: &str) {
    let run = |args, input| cli(root, Some(id), args, input);
    let read = ["project", "vision", "game"];
    let initial = run(&read, Value::Null).await.unwrap();
    assert_eq!(initial["revision"], 0);
    assert!(initial["body"].is_null());
    let create = ["project", "vision", "game", "set", "--revision", "0"];
    assert!(run(&create, json!("   ")).await.is_err());
    assert!(run(
        &["project", "vision", "game", "review", "--revision", "0"],
        json!("Keep")
    )
    .await
    .is_err());
    let first = "# Direction\nChoose a route.\n";
    assert_eq!(run(&create, json!(first)).await.unwrap()["revision"], 1);
    let current = project(root, "vision", "game", Value::Null).await;
    assert_eq!(current["author_id"], id);
    assert_eq!(current["body"], first);
    assert!(current["last_review_at"].is_null());
    assert!(run(&create, json!("Stale"))
        .await
        .unwrap_err()
        .contains("stale vision revision"));
    let review = ["project", "vision", "game", "review", "--revision", "1"];
    let (a, b) = tokio::join!(run(&review, json!("Hold A")), run(&review, json!("Hold B")));
    assert_ne!(a.is_ok(), b.is_ok());
    let kept = run(&read, Value::Null).await.unwrap();
    assert_eq!(kept["revision"], 2);
    assert_eq!(kept["body"], first);
    assert!(kept["last_review_at"].is_string());
    run(
        &[
            "project",
            "vision",
            "game",
            "set",
            "--revision",
            "2",
            "--review",
            "Change after play",
        ],
        json!("New direction"),
    )
    .await
    .unwrap();
    run(
        &["project", "vision", "game", "set", "--revision", "3"],
        json!("Clarified"),
    )
    .await
    .unwrap();
    let history = run(&["project", "vision", "game", "history"], Value::Null)
        .await
        .unwrap();
    assert_eq!(history.as_array().unwrap().len(), 4);
    assert_eq!(history[0]["body"], "Clarified");
    assert_eq!(history[0]["first_published_at"], history[3]["created_at"]);
    assert_eq!(history[0]["last_review_at"], history[1]["created_at"]);
    assert_eq!(history[1]["review"], "Change after play");
    assert_eq!(history[3]["body"], first);
    assert_eq!(
        cli(root, None, &read, Value::Null).await.unwrap()["revision"],
        0
    );
    assert_eq!(
        project(root, "vision", "other", Value::Null).await["revision"],
        0
    );
    assert_eq!(
        cli(
            root,
            None,
            &["project", "--all-tenants", "vision", "game"],
            Value::Null
        )
        .await
        .unwrap(),
        json!([history[0]])
    );
    assert!(run(
        &[
            "project",
            "--tenant",
            "personal",
            "vision",
            "game",
            "set",
            "--revision",
            "0"
        ],
        json!("Wrong tenant")
    )
    .await
    .is_err());
    assert!(run(
        &["project", "vision", "other", "set", "--revision", "0"],
        json!("Wrong repo")
    )
    .await
    .is_err());
    assert!(cli(root, None, &create, json!("No session")).await.is_err());
}

async fn check_window(pool: &sulion::db::Pool, root: &Path, id: &str) {
    // The oldest attempt crosses the cutoff and falls outside the default 50.
    sqlx::query(
        "WITH seed AS (
           SELECT gen_random_uuid() AS id, n FROM generate_series(0,52) n
         ), owners AS (
           INSERT INTO session_owners(id, tenant_id, project_role)
           SELECT id,'testament','maintainer' FROM seed RETURNING id
         )
         INSERT INTO pty_sessions(id,repo,state,working_dir,created_at,ended_at)
         SELECT id,'game','dead','/tmp',
                now()-CASE n WHEN 0 THEN interval '9 hours' WHEN 1 THEN interval '10 hours'
                      ELSE n*interval '1 minute' END,
                now()-CASE n WHEN 0 THEN interval '7 hours' WHEN 1 THEN interval '9 hours'
                      ELSE n*interval '1 minute'-interval '10 seconds' END
         FROM seed JOIN owners USING(id)",
    )
    .execute(pool)
    .await
    .unwrap();
    let window = ["project", "velocity", "game", "--hours", "8"];
    let data = cli(root, Some(id), &window, Value::Null).await.unwrap();
    let seconds = data["maintainer"]["session_seconds"].as_f64().unwrap();
    assert!((seconds - 4110.0).abs() < 5.0, "{seconds}");
    assert_eq!(data["maintainer"]["completed"], 0);
    assert_eq!(data["maintainer"]["busy_seconds"], 0.0);
    assert_eq!(
        cli(root, None, &window, Value::Null).await.unwrap(),
        json!({})
    );
    assert!(cli(
        root,
        Some(id),
        &["project", "velocity", "game", "--hours", "0"],
        Value::Null
    )
    .await
    .is_err());
}
