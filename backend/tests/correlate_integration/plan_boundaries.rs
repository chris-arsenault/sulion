use super::*;
use serde_json::{json, Value};

async fn cli(sock: &Path, pty: Uuid, args: &[&str], code: i32) -> (String, String) {
    cli_with_input(sock, pty, args, code, "").await
}

async fn cli_with_input(
    sock: &Path,
    pty: Uuid,
    args: &[&str],
    code: i32,
    input: &str,
) -> (String, String) {
    use std::process::Stdio;
    let output = tokio::time::timeout(Duration::from_secs(15), async {
        let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_sulion"))
            .arg("plan")
            .args(args)
            .env("SULION_PTY_ID", pty.to_string())
            .env("SULION_CORRELATE_SOCK", sock)
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .await
            .unwrap();
        child.wait_with_output().await
    })
    .await
    .unwrap()
    .unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert_eq!(
        output.status.code(),
        Some(code),
        "{args:?}\n{stdout}\n{stderr}"
    );
    (stdout, stderr)
}

#[tokio::test]
async fn plan_cli_recovers_boundaries_and_questions_and_preserves_json_output() {
    let pool = fresh_pool().await;
    let pty = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO pty_sessions (id, repo, working_dir, state, created_at) \
         VALUES ($1, 'bounds', '/tmp', 'live', NOW())",
    )
    .bind(pty)
    .execute(&pool)
    .await
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("control.sock");
    let listener_pool = pool.clone();
    let listener_sock = sock.clone();
    let listener = tokio::spawn(async move { correlate::run(listener_pool, listener_sock).await });
    wait_for_socket(&sock).await;

    let (out, _) = cli(
        &sock,
        pty,
        &[
            "--json",
            "add",
            "Landscape",
            "--body",
            "Compose interesting landscapes",
            "--attach",
        ],
        0,
    )
    .await;
    let root: Value = serde_json::from_str(&out).unwrap();
    let root_id = root["id"].as_str().unwrap();

    let (out, _) = cli(
        &sock,
        pty,
        &[
            "--json",
            "entry",
            "add",
            "boundary",
            "Browser only",
            "--attribution",
            "user_requirement",
        ],
        0,
    )
    .await;
    let boundary_req: Value = serde_json::from_str(&out).unwrap();
    let boundary_req_id = boundary_req["id"].as_str().unwrap();

    cli(
        &sock,
        pty,
        &[
            "--json",
            "entry",
            "add",
            "boundary",
            "Smooth curves alone do not establish success",
            "--attribution",
            "user_correction",
        ],
        0,
    )
    .await;

    let (out, _) = cli(
        &sock,
        pty,
        &[
            "--json",
            "entry",
            "add",
            "question",
            "Which terrain shader should we target?",
        ],
        0,
    )
    .await;
    let question: Value = serde_json::from_str(&out).unwrap();
    let question_id = question["id"].as_str().unwrap();

    // Create a ready leaf child under Landscape and attach to it.
    let (out, err) = cli(
        &sock,
        pty,
        &[
            "--json", "add", "Terrain", "--under", root_id, "--state", "ready", "--size", "m",
            "--role", "engine", "--attach",
        ],
        0,
    )
    .await;
    let leaf: Value = serde_json::from_str(&out).unwrap();
    let leaf_id = leaf["id"].as_str().unwrap();
    assert!(
        err.contains("boundary [user_requirement]: Browser only"),
        "{err}"
    );
    assert!(
        err.contains("boundary [user_correction]: Smooth curves alone do not establish success"),
        "{err}"
    );
    assert!(
        err.contains("blocking question: Which terrain shader should we target?"),
        "{err}"
    );
    assert_eq!(leaf["dispatchable"], false);

    // Human-readable commands surface the inherited boundaries and blocking question.
    for args in [
        vec!["help"],
        vec!["current"],
        vec!["show", leaf_id],
        vec!["tree", root_id],
        vec!["ready"],
        vec!["questions"],
        vec!["history", leaf_id],
    ] {
        let (out, err) = cli(&sock, pty, &args, 0).await;
        let combined = format!("{out}{err}");
        assert!(combined.contains("Browser only"), "{args:?}: {combined}");
        assert!(
            combined.contains("Smooth curves alone do not establish success"),
            "{args:?}: {combined}"
        );
    }

    // Usage / service errors still print reminders to stderr.
    for (args, code) in [
        (vec!["edit", "--bogus"], 64),
        (vec![], 64),
        (vec!["entry", "add", "boundary", "Missing attribution"], 66),
    ] {
        let (out, err) = cli(&sock, pty, &args, code).await;
        assert!(
            format!("{out}{err}").contains("Browser only"),
            "{args:?}: {out}\n{err}"
        );
    }

    // Ready list is empty while the ancestor blocking question is open.
    let (out, _) = cli(&sock, pty, &["--json", "ready"], 0).await;
    assert_eq!(serde_json::from_str::<Value>(&out).unwrap(), json!([]));

    // Answer the blocking question with a decision -> leaf becomes ready.
    let (out, _) = cli(
        &sock,
        pty,
        &[
            "--json",
            "entry",
            "add",
            "--node",
            root_id,
            "decision",
            "Target WebGPU with WebGL2 fallback",
        ],
        0,
    )
    .await;
    let decision: Value = serde_json::from_str(&out).unwrap();
    let decision_id = decision["id"].as_str().unwrap();

    cli(
        &sock,
        pty,
        &[
            "--json",
            "entry",
            "edit",
            question_id,
            "--answer",
            decision_id,
        ],
        0,
    )
    .await;

    let (out, _) = cli(&sock, pty, &["--json", "ready"], 0).await;
    let ready: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(ready.as_array().unwrap().len(), 1);
    assert_eq!(ready[0]["id"], leaf_id);

    // Basis + evidence over CLI.
    cli(
        &sock,
        pty,
        &["--json", "basis", leaf_id, boundary_req_id],
        0,
    )
    .await;
    let (out, _) = cli(
        &sock,
        pty,
        &[
            "--json",
            "evidence",
            "Verified WebGPU render pass",
            "--ref",
            "shaders/terrain.wgsl",
        ],
        0,
    )
    .await;
    let ev: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(ev["observation"], "Verified WebGPU render pass");
    assert_eq!(ev["reference"], "shaders/terrain.wgsl");
    assert!(ev["ancestor_revisions"][root_id].is_number());

    // Retire the decision -> question reopens and ready becomes empty again.
    cli(&sock, pty, &["--json", "entry", "retire", decision_id], 0).await;
    let (out, _) = cli(&sock, pty, &["--json", "ready"], 0).await;
    assert_eq!(serde_json::from_str::<Value>(&out).unwrap(), json!([]));
    let (out, _) = cli(&sock, pty, &["--json", "questions"], 0).await;
    assert_eq!(
        serde_json::from_str::<Value>(&out).unwrap()[0]["entry"]["id"],
        question_id
    );

    // Diagram register / list / attach / detach via CLI.
    let workspace_file = dir.path().join("arconis.json");
    let diagram_ws = Uuid::new_v4();
    let room = "c".repeat(48);
    std::fs::write(
        &workspace_file,
        json!({"structuredContent": {"workspace_id": diagram_ws, "room_id": room, "title": "Terrain graph"}})
            .to_string(),
    )
    .unwrap();
    let (out, _) = cli(
        &sock,
        pty,
        &[
            "--json",
            "diagram",
            "register",
            workspace_file.to_str().unwrap(),
        ],
        0,
    )
    .await;
    let reg: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(reg["diagram"]["workspace_id"], diagram_ws.to_string());

    let (out, _) = cli(
        &sock,
        pty,
        &[
            "--json",
            "diagram",
            "attach",
            "Terrain graph",
            "--object",
            "heightmap",
        ],
        0,
    )
    .await;
    let attached_diag: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(attached_diag["diagrams"][0]["object_id"], "heightmap");

    let (out, _) = cli(
        &sock,
        pty,
        &["--json", "diagram", "detach", "Terrain graph"],
        0,
    )
    .await;
    let detached_diag: Value = serde_json::from_str(&out).unwrap();
    assert!(detached_diag.get("diagrams").is_none());

    // Detach and re-attach.
    cli(&sock, pty, &["detach"], 0).await;
    cli(&sock, pty, &["attach", root_id], 0).await;
    let (out, _) = cli(&sock, pty, &["--json", "current"], 0).await;
    assert_eq!(serde_json::from_str::<Value>(&out).unwrap()["id"], root_id);

    listener.abort();
}

#[tokio::test]
async fn plan_cli_patch_applies_atomically_and_rejects_stale_revisions() {
    let pool = fresh_pool().await;
    let pty = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO pty_sessions (id, repo, working_dir, state) VALUES ($1, 'drafts', '/tmp', 'live')",
    )
    .bind(pty)
    .execute(&pool)
    .await
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("control.sock");
    let listener_sock = sock.clone();
    let listener = tokio::spawn(async move { correlate::run(pool, listener_sock).await });
    wait_for_socket(&sock).await;

    let (schema_out, _) = cli(&sock, pty, &["patch", "--schema"], 0).await;
    let schema: Value = serde_json::from_str(&schema_out).unwrap();
    assert_eq!(schema["required"], json!(["operations"]));

    let (out, _) = cli(
        &sock,
        pty,
        &["--json", "add", "City refinement", "--attach"],
        0,
    )
    .await;
    let root: Value = serde_json::from_str(&out).unwrap();
    let root_id = root["id"].as_str().unwrap();

    // Atomic patch creating nested nodes with temp_id/parent_ref and editing root with revision check.
    let patch = json!({
        "reason": "Clarify design",
        "operations": [
            {
                "op": "edit_node",
                "node_id": root_id,
                "body": "Extend the existing refinement loop",
                "revision": root["revision"]
            },
            {
                "op": "create_node",
                "temp_id": "sub",
                "parent_id": root_id,
                "title": "Develop city",
                "state": "ready",
                "size": "m"
            },
            {
                "op": "create_node",
                "parent_ref": "sub",
                "title": "Grow streets",
                "state": "ready",
                "size": "s"
            }
        ]
    })
    .to_string();

    let (out, _) = cli_with_input(&sock, pty, &["--json", "patch", "-"], 0, &patch).await;
    let res: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(res["applied"], 3);
    assert!(res["created_node_ids"]["sub"].is_string());

    // Re-applying the same patch fails with revision conflict (exit 66).
    let (_, err) = cli_with_input(&sock, pty, &["patch", "-"], 66, &patch).await;
    assert!(err.contains("revision conflict"), "{err}");

    // Partial failure rolls back the entire batch.
    let failing = json!({
        "operations": [
            {
                "op": "edit_node",
                "node_id": root_id,
                "title": "Must roll back"
            },
            {
                "op": "edit_node",
                "node_id": Uuid::new_v4(),
                "title": "Missing target"
            }
        ]
    })
    .to_string();
    cli_with_input(&sock, pty, &["patch", "-"], 66, &failing).await;

    let (out, _) = cli(&sock, pty, &["--json", "current"], 0).await;
    let current: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(current["title"], "City refinement");
    assert_eq!(current["body"], "Extend the existing refinement loop");

    listener.abort();
}
