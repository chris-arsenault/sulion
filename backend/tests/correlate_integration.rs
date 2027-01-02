#![cfg(feature = "integration-tests")]

//! Correlation socket integration tests. Exercise the SessionStart-hook
//! path end-to-end: bind a socket, write a JSON line, verify the DB rows.

use std::io::BufRead;
use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;

use sulion::activity::ActivityState;
use sulion::codex::{run_launcher, LauncherConfig};
use sulion::correlate::{self, ControlRequest, CorrelateMsg, RuntimeEvent, RuntimeMsg};
use sulion::db;
use sulion::plans::{
    BoundaryAttribution, CreateEntryInput, CreateNodeInput, EditEntryInput, EditNodeInput,
    EntryKind, MoveNodeInput, NodeKind, NodeState, PatchOperation, PlanPatchInput,
    RecordEvidenceInput,
};
use sulion::pty::SpawnParams;

mod common;
#[path = "correlate_integration/plan_boundaries.rs"]
mod plan_boundaries;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use uuid::Uuid;

fn test_db_url() -> Option<String> {
    std::env::var("SULION_TEST_DB").ok()
}

async fn fresh_pool() -> db::Pool {
    let url = test_db_url().expect("SULION_TEST_DB");
    let pool = db::connect(&url).await.expect("connect");
    sqlx::query(
        "TRUNCATE retrieval_embedding_backfills, retrieval_embedding_sources, retrieval_embeddings, \
         plan_events, plan_attachments, plan_node_diagrams, plan_evidence, plan_node_basis, \
         plan_entries, plan_dependencies, plan_embeddings, plan_nodes, session_activity_state, \
         events, ingester_state, claude_sessions, pty_sessions, repos, \
         workspaces, workspace_dirty_paths RESTART IDENTITY CASCADE",
    )
    .execute(&pool)
    .await
    .ok();
    db::run_migrations(&pool).await.expect("migrate");
    pool
}

fn tmp_sock() -> PathBuf {
    std::env::temp_dir().join(format!("sulion-corr-{}.sock", Uuid::new_v4()))
}

async fn wait_for_socket(path: &Path) {
    for _ in 0..50 {
        if path.exists() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("socket never created: {}", path.display());
}

#[tokio::test]
async fn antigravity_title_callback_binds_the_foreground_conversation_and_activity() {
    let pool = fresh_pool().await;
    let pty = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO pty_sessions (id, repo, working_dir, state, agent_runtime_agent, agent_runtime_state) \
         VALUES ($1, 'repo', '/tmp', 'live', 'antigravity', 'running')",
    ).bind(pty).execute(&pool).await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("correlate.sock");
    let server = tokio::spawn(correlate::run(pool.clone(), sock.clone()));
    wait_for_socket(&sock).await;

    let first = Uuid::new_v4();
    let resumed = Uuid::new_v4();
    let reviewing = Uuid::new_v4();
    for (session, agent_state, waiting, expected_state, expected_gate) in [
        (
            first,
            "idle",
            true,
            "needs_input",
            Some(sulion::submitted_prompts::PromptGate::NeedsInput),
        ),
        (resumed, "idle", false, "awaiting_prompt", None),
        (reviewing, "reviewing", false, "awaiting_prompt", None),
    ] {
        let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_sulion"))
            .arg("antigravity-title")
            .env("SULION_PTY_ID", pty.to_string())
            .env("SULION_CORRELATE_SOCK", &sock)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(
                serde_json::json!({
                    "conversation_id": session,
                    "conversation_title": "Example conversation",
                    "agent_state": agent_state,
                    "tool_confirmation_pending": waiting,
                })
                .to_string()
                .as_bytes(),
            )
            .await
            .unwrap();
        let output = child.wait_with_output().await.unwrap();
        assert!(output.status.success());
        assert_eq!(output.stdout, b"Example conversation\n");
        let state: (Uuid, String, String) = sqlx::query_as(
            "SELECT p.current_session_uuid, p.current_session_agent, a.state FROM pty_sessions p \
             JOIN session_activity_state a ON a.pty_session_id = p.id WHERE p.id = $1",
        )
        .bind(pty)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(
            state,
            (
                session,
                "antigravity".to_string(),
                expected_state.to_string()
            )
        );
        assert_eq!(
            sulion::submitted_prompts::prompt_gate(&pool, pty)
                .await
                .unwrap(),
            expected_gate
        );
    }
    server.abort();
}

fn write_fake_codex(path: &Path) {
    std::fs::write(
        path,
        "#!/usr/bin/env bash\nset -euo pipefail\nexec 3>>\"$1\"\nprintf '{\"kind\":\"response_item\"}\\n' >&3\nsleep 0.6\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(path, perms).unwrap();
    }
}

fn write_fake_codex_with_nested_child(path: &Path) {
    std::fs::write(
        path,
        "#!/usr/bin/env bash\nset -euo pipefail\nchild_rollout=\"$1\"\nroot_rollout=\"$2\"\n(\n  exec 4>>\"${child_rollout}\"\n  printf '{\"kind\":\"response_item\",\"who\":\"child\"}\\n' >&4\n  sleep 1\n) &\nsleep 0.25\nexec 3>>\"${root_rollout}\"\nprintf '{\"kind\":\"response_item\",\"who\":\"root\"}\\n' >&3\nwait\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(path, perms).unwrap();
    }
}

#[tokio::test]
async fn apply_upserts_claude_session_and_points_pty() {
    let pool = fresh_pool().await;
    let mgr = common::devenv_backed_pty_manager(pool.clone()).await;

    // Create a real PTY so we have a live row to point at.
    let pty = mgr
        .spawn(SpawnParams {
            repo: "r".into(),
            working_dir: PathBuf::from("/tmp"),
            shell: PathBuf::from("/bin/sleep"),
            args: vec!["60".into()],
            ..Default::default()
        })
        .await
        .expect("spawn");

    let claude_uuid = Uuid::new_v4();
    correlate::apply(
        &pool,
        &CorrelateMsg {
            pty_id: pty.id,
            session_uuid: claude_uuid,
            agent: "claude-code".to_string(),
        },
    )
    .await
    .expect("apply");

    let (pty_link,): (Option<Uuid>,) =
        sqlx::query_as("SELECT pty_session_id FROM claude_sessions WHERE session_uuid = $1")
            .bind(claude_uuid)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(pty_link, Some(pty.id));

    let (current,): (Option<Uuid>,) =
        sqlx::query_as("SELECT current_session_uuid FROM pty_sessions WHERE id = $1")
            .bind(pty.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(current, Some(claude_uuid));

    mgr.delete(pty.id).await.ok();
}

#[tokio::test]
async fn second_claude_session_in_same_pty_updates_pointer() {
    let pool = fresh_pool().await;
    let mgr = common::devenv_backed_pty_manager(pool.clone()).await;
    let pty = mgr
        .spawn(SpawnParams {
            repo: "r".into(),
            working_dir: PathBuf::from("/tmp"),
            shell: PathBuf::from("/bin/sleep"),
            args: vec!["60".into()],
            ..Default::default()
        })
        .await
        .unwrap();

    let first = Uuid::new_v4();
    let second = Uuid::new_v4();
    correlate::apply(
        &pool,
        &CorrelateMsg {
            pty_id: pty.id,
            session_uuid: first,
            agent: "claude-code".to_string(),
        },
    )
    .await
    .unwrap();
    correlate::apply(
        &pool,
        &CorrelateMsg {
            pty_id: pty.id,
            session_uuid: second,
            agent: "claude-code".to_string(),
        },
    )
    .await
    .unwrap();

    let (current,): (Option<Uuid>,) =
        sqlx::query_as("SELECT current_session_uuid FROM pty_sessions WHERE id = $1")
            .bind(pty.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(current, Some(second));

    // Both claude_sessions rows exist; the second is currently pointed at.
    let (n,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*)::BIGINT FROM claude_sessions WHERE session_uuid IN ($1, $2)",
    )
    .bind(first)
    .bind(second)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(n, 2);

    mgr.delete(pty.id).await.ok();
}

#[tokio::test]
async fn resuming_a_session_in_a_new_pty_releases_the_old_pty() {
    let pool = fresh_pool().await;
    let mgr = common::devenv_backed_pty_manager(pool.clone()).await;
    let old_pty = mgr
        .spawn(SpawnParams {
            repo: "r".into(),
            working_dir: PathBuf::from("/tmp"),
            shell: PathBuf::from("/bin/sleep"),
            args: vec!["60".into()],
            ..Default::default()
        })
        .await
        .unwrap();
    let new_pty = mgr
        .spawn(SpawnParams {
            repo: "r".into(),
            working_dir: PathBuf::from("/tmp"),
            shell: PathBuf::from("/bin/sleep"),
            args: vec!["60".into()],
            ..Default::default()
        })
        .await
        .unwrap();

    let session = Uuid::new_v4();
    correlate::apply(
        &pool,
        &CorrelateMsg {
            pty_id: old_pty.id,
            session_uuid: session,
            agent: "claude-code".to_string(),
        },
    )
    .await
    .unwrap();
    correlate::apply(
        &pool,
        &CorrelateMsg {
            pty_id: new_pty.id,
            session_uuid: session,
            agent: "claude-code".to_string(),
        },
    )
    .await
    .unwrap();

    // The session moved: exactly one PTY row may claim it, and it is the new one.
    let rows: Vec<(Uuid, Option<Uuid>, Option<String>)> = sqlx::query_as(
        "SELECT id, current_session_uuid, current_session_agent \
         FROM pty_sessions WHERE id IN ($1, $2)",
    )
    .bind(old_pty.id)
    .bind(new_pty.id)
    .fetch_all(&pool)
    .await
    .unwrap();
    for (id, current, agent) in rows {
        if id == new_pty.id {
            assert_eq!(current, Some(session));
            assert_eq!(agent.as_deref(), Some("claude-code"));
        } else {
            assert_eq!(current, None, "old PTY must release the resumed session");
            assert_eq!(agent, None);
        }
    }

    mgr.delete(old_pty.id).await.ok();
    mgr.delete(new_pty.id).await.ok();
}

#[tokio::test]
async fn socket_listener_accepts_json_line_and_updates_db() {
    let pool = fresh_pool().await;
    let mgr = common::devenv_backed_pty_manager(pool.clone()).await;
    let pty = mgr
        .spawn(SpawnParams {
            repo: "r".into(),
            working_dir: PathBuf::from("/tmp"),
            shell: PathBuf::from("/bin/sleep"),
            args: vec!["60".into()],
            ..Default::default()
        })
        .await
        .unwrap();

    let sock = tmp_sock();
    let sock_for_listener = sock.clone();
    let listener_pool = pool.clone();
    let listener_task = tokio::spawn(async move {
        let _ = correlate::run(listener_pool, sock_for_listener).await;
    });

    wait_for_socket(&sock).await;

    let claude_uuid = Uuid::new_v4();
    let mut s = UnixStream::connect(&sock).await.expect("connect");
    let payload = format!(
        "{{\"pty_id\":\"{}\",\"claude_session_uuid\":\"{}\"}}\n",
        pty.id, claude_uuid
    );
    s.write_all(payload.as_bytes()).await.expect("write");

    // Read the ack so we know the server has committed.
    let mut reader = BufReader::new(s);
    let mut ack = String::new();
    let _ = tokio::time::timeout(Duration::from_secs(2), reader.read_line(&mut ack)).await;
    assert!(ack.contains("ok"), "expected 'ok' ack, got {ack:?}");

    let (current,): (Option<Uuid>,) =
        sqlx::query_as("SELECT current_session_uuid FROM pty_sessions WHERE id = $1")
            .bind(pty.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(current, Some(claude_uuid));

    listener_task.abort();
    mgr.delete(pty.id).await.ok();
    let _ = std::fs::remove_file(&sock);
}

#[tokio::test]
async fn runtime_running_waits_for_pty_row_insert() {
    let pool = fresh_pool().await;
    let pty_id = Uuid::new_v4();
    let runtime_pool = pool.clone();
    let runtime_task = tokio::spawn(async move {
        correlate::apply_runtime(
            &runtime_pool,
            &RuntimeMsg {
                pty_id,
                agent: "codex".to_string(),
                event: RuntimeEvent::Running,
                exit_code: None,
            },
        )
        .await
        .unwrap();
    });

    tokio::time::sleep(Duration::from_millis(100)).await;
    sqlx::query(
        "INSERT INTO pty_sessions (id, repo, working_dir, state, created_at, \
             agent_runtime_agent, agent_runtime_state, agent_runtime_started_at) \
         VALUES ($1, $2, $3, 'live', NOW(), 'codex', 'starting', NOW())",
    )
    .bind(pty_id)
    .bind("r")
    .bind("/tmp")
    .execute(&pool)
    .await
    .unwrap();

    tokio::time::timeout(Duration::from_secs(2), runtime_task)
        .await
        .expect("runtime update timed out")
        .unwrap();

    let (agent, state): (Option<String>, String) = sqlx::query_as(
        "SELECT agent_runtime_agent, agent_runtime_state \
           FROM pty_sessions WHERE id = $1",
    )
    .bind(pty_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(agent.as_deref(), Some("codex"));
    assert_eq!(state, "running");
}

#[tokio::test(flavor = "current_thread")]
async fn codex_launcher_correlates_session_uuid_from_open_rollout_file() {
    let pool = fresh_pool().await;
    let pty_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO pty_sessions (id, repo, working_dir, state, created_at) \
         VALUES ($1, $2, $3, 'live', NOW())",
    )
    .bind(pty_id)
    .bind("r")
    .bind("/tmp")
    .execute(&pool)
    .await
    .unwrap();

    let sock = tmp_sock();
    let sock_for_listener = sock.clone();
    let listener_pool = pool.clone();
    let listener_task = tokio::spawn(async move {
        let _ = correlate::run(listener_pool, sock_for_listener).await;
    });

    wait_for_socket(&sock).await;

    let tmp = tempfile::tempdir().unwrap();
    let sessions_dir = tmp.path().join("sessions");
    let day_dir = sessions_dir.join("2026").join("04").join("19");
    std::fs::create_dir_all(&day_dir).unwrap();

    let session_uuid = Uuid::new_v4();
    let rollout_path = day_dir.join(format!("rollout-2026-04-19T01-53-43-{session_uuid}.jsonl"));
    assert_eq!(
        sulion::ingest::parse_codex_session_uuid(&rollout_path),
        Some(session_uuid)
    );

    let fake_codex = tmp.path().join("fake-codex.sh");
    write_fake_codex(&fake_codex);

    let code = tokio::time::timeout(
        Duration::from_secs(3),
        run_launcher(LauncherConfig {
            codex_bin: fake_codex,
            pty_id,
            sessions_dir: sessions_dir.clone(),
            correlate_sock: sock.clone(),
            agent: "codex".to_string(),
            args: vec![rollout_path.into_os_string()],
        }),
    )
    .await
    .expect("launcher timed out")
    .unwrap();
    assert_eq!(code, 0);

    let (current_uuid, current_agent): (Option<Uuid>, Option<String>) = sqlx::query_as(
        "SELECT current_session_uuid, current_session_agent \
           FROM pty_sessions WHERE id = $1",
    )
    .bind(pty_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(current_uuid, Some(session_uuid));
    assert_eq!(current_agent.as_deref(), Some("codex"));

    let (linked_pty, stored_agent): (Option<Uuid>, String) =
        sqlx::query_as("SELECT pty_session_id, agent FROM claude_sessions WHERE session_uuid = $1")
            .bind(session_uuid)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(linked_pty, Some(pty_id));
    assert_eq!(stored_agent, "codex");

    listener_task.abort();
    let _ = std::fs::remove_file(&sock);
}

#[tokio::test(flavor = "current_thread")]
async fn codex_launcher_ignores_nested_child_rollout_files() {
    let pool = fresh_pool().await;
    let pty_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO pty_sessions (id, repo, working_dir, state, created_at) \
         VALUES ($1, $2, $3, 'live', NOW())",
    )
    .bind(pty_id)
    .bind("r")
    .bind("/tmp")
    .execute(&pool)
    .await
    .unwrap();

    let sock = tmp_sock();
    let sock_for_listener = sock.clone();
    let listener_pool = pool.clone();
    let listener_task = tokio::spawn(async move {
        let _ = correlate::run(listener_pool, sock_for_listener).await;
    });

    wait_for_socket(&sock).await;

    let tmp = tempfile::tempdir().unwrap();
    let sessions_dir = tmp.path().join("sessions");
    let day_dir = sessions_dir.join("2026").join("04").join("19");
    std::fs::create_dir_all(&day_dir).unwrap();

    let root_session_uuid = Uuid::new_v4();
    let child_session_uuid = Uuid::new_v4();
    let root_rollout = day_dir.join(format!(
        "rollout-2026-04-19T01-53-43-{root_session_uuid}.jsonl"
    ));
    let child_rollout = day_dir.join(format!(
        "rollout-2026-04-19T01-53-44-{child_session_uuid}.jsonl"
    ));

    let fake_codex = tmp.path().join("fake-codex-nested.sh");
    write_fake_codex_with_nested_child(&fake_codex);

    let code = tokio::time::timeout(
        Duration::from_secs(3),
        run_launcher(LauncherConfig {
            codex_bin: fake_codex,
            pty_id,
            sessions_dir,
            correlate_sock: sock.clone(),
            agent: "codex".to_string(),
            args: vec![
                child_rollout.into_os_string(),
                root_rollout.into_os_string(),
            ],
        }),
    )
    .await
    .expect("launcher timed out")
    .unwrap();
    assert_eq!(code, 0);

    let (current_uuid, current_agent): (Option<Uuid>, Option<String>) = sqlx::query_as(
        "SELECT current_session_uuid, current_session_agent \
           FROM pty_sessions WHERE id = $1",
    )
    .bind(pty_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(current_uuid, Some(root_session_uuid));
    assert_eq!(current_agent.as_deref(), Some("codex"));

    let child_link: Option<(Option<Uuid>,)> =
        sqlx::query_as("SELECT pty_session_id FROM claude_sessions WHERE session_uuid = $1")
            .bind(child_session_uuid)
            .fetch_optional(&pool)
            .await
            .unwrap();
    assert_eq!(child_link, None);

    listener_task.abort();
    let _ = std::fs::remove_file(&sock);
}

#[tokio::test(flavor = "current_thread")]
async fn codex_launcher_exits_when_correlation_ack_never_arrives() {
    let tmp = tempfile::tempdir().unwrap();
    let sessions_dir = tmp.path().join("sessions");
    let day_dir = sessions_dir.join("2026").join("04").join("19");
    std::fs::create_dir_all(&day_dir).unwrap();

    let session_uuid = Uuid::new_v4();
    let rollout_path = day_dir.join(format!("rollout-2026-04-19T01-53-43-{session_uuid}.jsonl"));
    let fake_codex = tmp.path().join("fake-codex.sh");
    write_fake_codex(&fake_codex);

    let sock = tmp_sock();
    let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
    let server = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut reader = std::io::BufReader::new(stream);
        let mut payload = String::new();
        reader.read_line(&mut payload).unwrap();
        std::thread::sleep(Duration::from_secs(2));
        payload
    });

    let started = tokio::time::Instant::now();
    let code = tokio::time::timeout(
        Duration::from_secs(3),
        run_launcher(LauncherConfig {
            codex_bin: fake_codex,
            pty_id: Uuid::new_v4(),
            sessions_dir,
            correlate_sock: sock.clone(),
            agent: "codex".to_string(),
            args: vec![rollout_path.into_os_string()],
        }),
    )
    .await
    .expect("launcher timed out")
    .unwrap();
    assert_eq!(code, 0);
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "launcher should bound correlation ACK waits"
    );

    let payload = server.join().unwrap();
    assert!(payload.contains(&session_uuid.to_string()));
    assert!(payload.contains("\"agent\":\"codex\""));

    let _ = std::fs::remove_file(&sock);
}

#[tokio::test]
async fn control_socket_plan_tree_lifecycle_and_explicit_attention() {
    let pool = fresh_pool().await;
    let pty_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO pty_sessions (id, repo, working_dir, state, created_at) \
         VALUES ($1, 'r', '/tmp', 'live', NOW())",
    )
    .bind(pty_id)
    .execute(&pool)
    .await
    .unwrap();

    let sock = tmp_sock();
    let socket_path = sock.clone();
    let listener_pool = pool.clone();
    let listener_task = tokio::spawn(async move {
        let _ = correlate::run(listener_pool, socket_path).await;
    });
    wait_for_socket(&sock).await;

    // Create root node and attach PTY.
    let created = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanCreateNode {
            input: CreateNodeInput {
                repo_name: String::new(),
                parent_id: None,
                kind: NodeKind::Task,
                title: "Published work".to_string(),
                body: "Short durable progress".to_string(),
                acceptance: "All subtasks complete".to_string(),
                size: None,
                state: Some(NodeState::InProgress),
                assigned_role: None,
                attach_current_pty: true,
                note: Some("kickoff".to_string()),
            },
        },
    )
    .await
    .unwrap();
    assert!(created.ok, "{:?}", created.error);
    let root = created.data.unwrap();
    let root_id: Uuid = root["id"].as_str().unwrap().parse().unwrap();
    assert_eq!(root["title"], "Published work");
    assert_eq!(root["depth"], 0);
    assert_eq!(root["root_id"], root_id.to_string());
    assert_eq!(root["attachments"][0]["pty_session_id"], pty_id.to_string());
    assert_eq!(root["attachments"][0]["claimed"], false);

    // Create two leaf children + a grandchild (depth 2).
    let child_a = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanCreateNode {
            input: CreateNodeInput {
                parent_id: Some(root_id),
                title: "Build".to_string(),
                body: "Implement core".to_string(),
                acceptance: "Unit tests pass".to_string(),
                size: Some("m".to_string()),
                state: Some(NodeState::Ready),
                assigned_role: Some("implementer".to_string()),
                ..Default::default()
            },
        },
    )
    .await
    .unwrap();
    assert!(child_a.ok, "{:?}", child_a.error);
    let child_a_val = child_a.data.unwrap();
    let child_a_id: Uuid = child_a_val["id"].as_str().unwrap().parse().unwrap();
    assert_eq!(child_a_val["depth"], 1);
    assert_eq!(child_a_val["size"], "m");
    assert_eq!(child_a_val["is_leaf"], true);
    assert_eq!(child_a_val["dispatchable"], true);

    let child_b = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanCreateNode {
            input: CreateNodeInput {
                parent_id: Some(root_id),
                title: "Verify".to_string(),
                state: Some(NodeState::Ready),
                ..Default::default()
            },
        },
    )
    .await
    .unwrap();
    assert!(child_b.ok, "{:?}", child_b.error);
    let child_b_id: Uuid = child_b.data.unwrap()["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();

    let grandchild = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanCreateNode {
            input: CreateNodeInput {
                parent_id: Some(child_b_id),
                title: "Integration checks".to_string(),
                state: Some(NodeState::Ready),
                ..Default::default()
            },
        },
    )
    .await
    .unwrap();
    assert!(grandchild.ok, "{:?}", grandchild.error);
    let gc_val = grandchild.data.unwrap();
    let gc_id: Uuid = gc_val["id"].as_str().unwrap().parse().unwrap();
    assert_eq!(gc_val["depth"], 2);
    assert_eq!(gc_val["root_id"], root_id.to_string());
    assert_eq!(gc_val["ancestors"].as_array().unwrap().len(), 2);

    // Lookup by #1, hex prefix, and exact title.
    for query in [
        "#1".to_string(),
        root_id.to_string()[..8].to_string(),
        "Published work".to_string(),
    ] {
        let looked_up = correlate::send_control(
            &sock,
            pty_id,
            ControlRequest::PlanLookup {
                query: query.clone(),
            },
        )
        .await
        .unwrap();
        assert!(looked_up.ok, "{query}: {:?}", looked_up.error);
        assert_eq!(looked_up.data.unwrap(), root_id.to_string());
    }

    // Tree returns all 4 nodes in depth order with leaf rollups.
    let tree = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanTree {
            node_id: Some(root_id),
            include_closed: false,
        },
    )
    .await
    .unwrap();
    assert!(tree.ok, "{:?}", tree.error);
    let tree_nodes = tree.data.unwrap();
    let tree_arr = tree_nodes.as_array().unwrap();
    assert_eq!(tree_arr.len(), 4);
    assert_eq!(tree_arr[0]["total_leaves"], 2);
    assert_eq!(tree_arr[0]["is_leaf"], false);

    // Rename + optimistic revision conflict rejection.
    let renamed = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanEditNode {
            node_id: Some(child_a_id),
            input: EditNodeInput {
                title: Some("Renamed build".to_string()),
                revision: Some(1),
                ..Default::default()
            },
        },
    )
    .await
    .unwrap();
    assert!(renamed.ok, "{:?}", renamed.error);
    assert_eq!(renamed.data.unwrap()["revision"], 2);

    let stale = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanEditNode {
            node_id: Some(child_a_id),
            input: EditNodeInput {
                title: Some("Stale write".to_string()),
                revision: Some(1),
                ..Default::default()
            },
        },
    )
    .await
    .unwrap();
    assert!(!stale.ok);
    assert!(stale.error.unwrap().contains("revision conflict"));

    // Reparenting & reordering via move + cycle rejection.
    let cycle_move = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanMoveNode {
            node_id: root_id,
            input: MoveNodeInput {
                parent_id: Some(gc_id),
                ..Default::default()
            },
        },
    )
    .await
    .unwrap();
    assert!(!cycle_move.ok);
    assert!(cycle_move.error.unwrap().contains("descendant"));

    let self_move = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanMoveNode {
            node_id: child_a_id,
            input: MoveNodeInput {
                parent_id: Some(child_a_id),
                ..Default::default()
            },
        },
    )
    .await
    .unwrap();
    assert!(!self_move.ok);

    // Move grandchild directly under root at start.
    let moved = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanMoveNode {
            node_id: gc_id,
            input: MoveNodeInput {
                parent_id: Some(root_id),
                to_start: true,
                note: Some("flatten".to_string()),
                ..Default::default()
            },
        },
    )
    .await
    .unwrap();
    assert!(moved.ok, "{:?}", moved.error);
    let moved_val = moved.data.unwrap();
    assert_eq!(moved_val["parent_id"], root_id.to_string());
    assert_eq!(moved_val["position"], 1);
    assert_eq!(moved_val["depth"], 1);

    // Cross-tree dependency + cycle rejection + ready gating.
    let other_root = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanCreateNode {
            input: CreateNodeInput {
                title: "Prereq root".to_string(),
                state: Some(NodeState::Ready),
                ..Default::default()
            },
        },
    )
    .await
    .unwrap();
    assert!(other_root.ok, "{:?}", other_root.error);
    let prereq_id: Uuid = other_root.data.unwrap()["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();

    let dep_added = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanAddDependency {
            node_id: child_a_id,
            depends_on_id: prereq_id,
        },
    )
    .await
    .unwrap();
    assert!(dep_added.ok, "{:?}", dep_added.error);
    assert_eq!(dep_added.data.unwrap()["dispatchable"], false);

    // Dependency cycle rejection (prereq -> child_a when child_a -> prereq).
    let dep_cycle = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanAddDependency {
            node_id: prereq_id,
            depends_on_id: child_a_id,
        },
    )
    .await
    .unwrap();
    assert!(!dep_cycle.ok);
    assert!(dep_cycle.error.unwrap().contains("cycle"));

    // Ready list excludes child_a until prereq_id is done.
    let ready_before = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanReady {
            root_id: Some(root_id),
        },
    )
    .await
    .unwrap();
    assert!(ready_before.ok, "{:?}", ready_before.error);
    let ready_ids: Vec<String> = ready_before
        .data
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["id"].as_str().unwrap().to_string())
        .collect();
    assert!(!ready_ids.contains(&child_a_id.to_string()));

    // Complete prereq_id -> child_a becomes ready & dispatchable.
    let prereq_done = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanEditNode {
            node_id: Some(prereq_id),
            input: EditNodeInput {
                state: Some(NodeState::Done),
                ..Default::default()
            },
        },
    )
    .await
    .unwrap();
    assert!(prereq_done.ok, "{:?}", prereq_done.error);

    let child_a_now = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanShow {
            node_id: Some(child_a_id),
        },
    )
    .await
    .unwrap();
    assert_eq!(child_a_now.data.unwrap()["dispatchable"], true);

    // Remove dependency succeeds.
    let dep_removed = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanRemoveDependency {
            node_id: child_a_id,
            depends_on_id: prereq_id,
        },
    )
    .await
    .unwrap();
    assert!(dep_removed.ok, "{:?}", dep_removed.error);
    assert_eq!(
        dep_removed.data.unwrap()["dependencies"]
            .as_array()
            .unwrap()
            .len(),
        0
    );

    // Explicit attention is preserved over automatic ingester AwaitingPrompt.
    let attention = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::ActivitySet {
            state: ActivityState::NeedsInput,
            summary: Some("Choose an API shape".to_string()),
            reason: Some("Two durable options remain".to_string()),
        },
    )
    .await
    .unwrap();
    assert!(attention.ok, "{:?}", attention.error);
    assert_eq!(attention.data.unwrap()["state"], "needs_input");

    sulion::activity::set(
        &pool,
        pty_id,
        ActivityState::AwaitingPrompt,
        Some("automatic turn complete"),
        None,
        "ingester",
        "explicit",
    )
    .await
    .unwrap();
    let current = correlate::send_control(&sock, pty_id, ControlRequest::ActivityGet)
        .await
        .unwrap();
    assert!(current.ok, "{:?}", current.error);
    assert_eq!(current.data.unwrap()["state"], "needs_input");

    // Audit history records creation, rename, and dependency events.
    let history = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanHistory {
            node_id: Some(child_a_id),
        },
    )
    .await
    .unwrap();
    assert!(history.ok, "{:?}", history.error);
    let events = history.data.unwrap();
    let events = events.as_array().unwrap();
    assert!(events.len() >= 4, "{events:?}");
    assert!(events
        .iter()
        .any(|e| e["from_title"] == "Build" && e["to_title"] == "Renamed build"));

    listener_task.abort();
    let _ = std::fs::remove_file(&sock);
}

#[tokio::test]
async fn control_socket_entries_questions_basis_evidence_patch_and_attachments() {
    let pool = fresh_pool().await;
    let pty_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO pty_sessions (id, repo, working_dir, state, created_at) \
         VALUES ($1, 'r', '/tmp', 'live', NOW())",
    )
    .bind(pty_id)
    .execute(&pool)
    .await
    .unwrap();

    let sock = tmp_sock();
    let socket_path = sock.clone();
    let listener_pool = pool.clone();
    let listener_task = tokio::spawn(async move {
        let _ = correlate::run(listener_pool, socket_path).await;
    });
    wait_for_socket(&sock).await;

    // Create root and a ready leaf child.
    let root: serde_json::Value = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanCreateNode {
            input: CreateNodeInput {
                title: "Auth migration".to_string(),
                attach_current_pty: true,
                ..Default::default()
            },
        },
    )
    .await
    .unwrap()
    .data
    .unwrap();
    let root_id: Uuid = root["id"].as_str().unwrap().parse().unwrap();

    let leaf: serde_json::Value = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanCreateNode {
            input: CreateNodeInput {
                parent_id: Some(root_id),
                title: "Token validator".to_string(),
                state: Some(NodeState::Ready),
                ..Default::default()
            },
        },
    )
    .await
    .unwrap()
    .data
    .unwrap();
    let leaf_id: Uuid = leaf["id"].as_str().unwrap().parse().unwrap();

    // All 5 entry kinds + boundary attribution validation.
    let missing_attr = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanAddEntry {
            node_id: Some(root_id),
            input: CreateEntryInput {
                kind: EntryKind::Boundary,
                text: "LAN only".to_string(),
                rationale: None,
                source: None,
                attribution: None,
                provisional: None,
                blocking: None,
            },
        },
    )
    .await
    .unwrap();
    assert!(!missing_attr.ok);

    let req_entry = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanAddEntry {
            node_id: Some(root_id),
            input: CreateEntryInput {
                kind: EntryKind::Requirement,
                text: "Zero downtime cutover".to_string(),
                rationale: Some("Production traffic".to_string()),
                source: Some("user turn".to_string()),
                attribution: None,
                provisional: None,
                blocking: None,
            },
        },
    )
    .await
    .unwrap();
    assert!(req_entry.ok, "{:?}", req_entry.error);

    let boundary_entry = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanAddEntry {
            node_id: Some(root_id),
            input: CreateEntryInput {
                kind: EntryKind::Boundary,
                text: "LAN only".to_string(),
                rationale: None,
                source: None,
                attribution: Some(BoundaryAttribution::UserRequirement),
                provisional: None,
                blocking: None,
            },
        },
    )
    .await
    .unwrap();
    assert!(boundary_entry.ok, "{:?}", boundary_entry.error);
    let boundary_id: Uuid = boundary_entry.data.unwrap()["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();

    let assumption_entry = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanAddEntry {
            node_id: Some(root_id),
            input: CreateEntryInput {
                kind: EntryKind::Assumption,
                text: "JWKS rotates weekly".to_string(),
                rationale: None,
                source: None,
                attribution: None,
                provisional: None,
                blocking: None,
            },
        },
    )
    .await
    .unwrap();
    assert!(assumption_entry.ok, "{:?}", assumption_entry.error);

    // Blocking question on root gates `ready` & `dispatchable` on leaf child.
    let q_entry = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanAddEntry {
            node_id: Some(root_id),
            input: CreateEntryInput {
                kind: EntryKind::Question,
                text: "Which signing algorithm?".to_string(),
                rationale: None,
                source: None,
                attribution: None,
                provisional: None,
                blocking: Some(true),
            },
        },
    )
    .await
    .unwrap();
    assert!(q_entry.ok, "{:?}", q_entry.error);
    let question_id: Uuid = q_entry.data.unwrap()["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();

    let ready = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanReady {
            root_id: Some(root_id),
        },
    )
    .await
    .unwrap();
    assert_eq!(ready.data.unwrap().as_array().unwrap().len(), 0);

    let open_qs = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanQuestions {
            root_id: Some(root_id),
        },
    )
    .await
    .unwrap();
    assert_eq!(open_qs.data.unwrap().as_array().unwrap().len(), 1);

    // Provisional decision cannot answer a question.
    let dec_entry = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanAddEntry {
            node_id: Some(root_id),
            input: CreateEntryInput {
                kind: EntryKind::Decision,
                text: "Use RS256".to_string(),
                rationale: Some("Matches Cognito".to_string()),
                source: None,
                attribution: None,
                provisional: Some(true),
                blocking: None,
            },
        },
    )
    .await
    .unwrap();
    assert!(dec_entry.ok, "{:?}", dec_entry.error);
    let decision_id: Uuid = dec_entry.data.unwrap()["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();

    let bad_answer = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanEditEntry {
            entry_id: question_id,
            input: EditEntryInput {
                answer_entry_id: Some(decision_id),
                ..Default::default()
            },
        },
    )
    .await
    .unwrap();
    assert!(!bad_answer.ok);
    assert!(bad_answer.error.unwrap().contains("provisional"));

    // Finalize decision and answer the question -> leaf becomes ready!
    let finalized = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanEditEntry {
            entry_id: decision_id,
            input: EditEntryInput {
                provisional: Some(false),
                ..Default::default()
            },
        },
    )
    .await
    .unwrap();
    assert!(finalized.ok, "{:?}", finalized.error);

    let answered = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanEditEntry {
            entry_id: question_id,
            input: EditEntryInput {
                answer_entry_id: Some(decision_id),
                ..Default::default()
            },
        },
    )
    .await
    .unwrap();
    assert!(answered.ok, "{:?}", answered.error);

    let ready_now = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanReady {
            root_id: Some(root_id),
        },
    )
    .await
    .unwrap();
    let ready_arr = ready_now.data.unwrap();
    assert_eq!(ready_arr.as_array().unwrap().len(), 1);
    assert_eq!(ready_arr[0]["id"], leaf_id.to_string());

    // Retiring the answering decision automatically reopens the question and re-blocks ready!
    let retired = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanRetireEntry {
            entry_id: decision_id,
            superseded_by: None,
        },
    )
    .await
    .unwrap();
    assert!(retired.ok, "{:?}", retired.error);

    let ready_reblocked = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanReady {
            root_id: Some(root_id),
        },
    )
    .await
    .unwrap();
    assert_eq!(ready_reblocked.data.unwrap().as_array().unwrap().len(), 0);
    let reopened_qs = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanQuestions {
            root_id: Some(root_id),
        },
    )
    .await
    .unwrap();
    assert_eq!(reopened_qs.data.unwrap().as_array().unwrap().len(), 1);

    // Basis staleness tracking: link leaf to boundary_id, then edit boundary_id substantively.
    let with_basis = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanSetBasis {
            node_id: leaf_id,
            entry_ids: vec![boundary_id],
        },
    )
    .await
    .unwrap();
    assert!(with_basis.ok, "{:?}", with_basis.error);
    let wb = with_basis.data.unwrap();
    assert_eq!(wb["needs_review"], false);
    assert_eq!(wb["basis"][0]["stale"], false);

    let edited_boundary = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanEditEntry {
            entry_id: boundary_id,
            input: EditEntryInput {
                text: "LAN only with mTLS".to_string().into(),
                ..Default::default()
            },
        },
    )
    .await
    .unwrap();
    assert!(edited_boundary.ok, "{:?}", edited_boundary.error);

    let stale_leaf = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanShow {
            node_id: Some(leaf_id),
        },
    )
    .await
    .unwrap()
    .data
    .unwrap();
    assert_eq!(stale_leaf["needs_review"], true);
    assert_eq!(stale_leaf["basis"][0]["stale"], true);
    assert_eq!(stale_leaf["basis"][0]["recorded_revision"], 1);
    assert_eq!(stale_leaf["basis"][0]["current_revision"], 2);

    // Evidence records node_revision and ancestor_revisions snapshot.
    let ev = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanRecordEvidence {
            node_id: Some(leaf_id),
            input: RecordEvidenceInput {
                observation: "Verified RS256 fixture".to_string(),
                reference: Some("backend/src/auth.rs".to_string()),
            },
        },
    )
    .await
    .unwrap();
    assert!(ev.ok, "{:?}", ev.error);
    let ev_val = ev.data.unwrap();
    assert_eq!(ev_val["observation"], "Verified RS256 fixture");
    assert_eq!(ev_val["reference"], "backend/src/auth.rs");
    assert!(ev_val["ancestor_revisions"][root_id.to_string()].is_number());

    // Atomic PlanPatch with temp_id / parent_ref + rollback on error.
    let patched = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanPatch {
            input: PlanPatchInput {
                reason: Some("Batch rollout".to_string()),
                operations: vec![
                    PatchOperation::CreateNode {
                        temp_id: Some("epic".to_string()),
                        parent_id: None,
                        parent_ref: None,
                        kind: NodeKind::Task,
                        title: "Patched epic".to_string(),
                        body: String::new(),
                        acceptance: String::new(),
                        size: None,
                        state: Some(NodeState::Draft),
                        assigned_role: None,
                        note: None,
                    },
                    PatchOperation::CreateNode {
                        temp_id: Some("task".to_string()),
                        parent_id: None,
                        parent_ref: Some("epic".to_string()),
                        kind: NodeKind::Task,
                        title: "Patched leaf".to_string(),
                        body: String::new(),
                        acceptance: String::new(),
                        size: Some("s".to_string()),
                        state: Some(NodeState::Ready),
                        assigned_role: None,
                        note: None,
                    },
                ],
            },
        },
    )
    .await
    .unwrap();
    assert!(patched.ok, "{:?}", patched.error);
    let patch_res = patched.data.unwrap();
    assert_eq!(patch_res["applied"], 2);
    assert!(patch_res["created_node_ids"]["epic"].is_string());
    assert!(patch_res["created_node_ids"]["task"].is_string());

    let bad_patch = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanPatch {
            input: PlanPatchInput {
                reason: Some("Should rollback".to_string()),
                operations: vec![
                    PatchOperation::EditNode {
                        node_id: leaf_id,
                        input: EditNodeInput {
                            title: Some("Uncommitted title".to_string()),
                            ..Default::default()
                        },
                    },
                    PatchOperation::EditNode {
                        node_id: Uuid::new_v4(),
                        input: EditNodeInput {
                            title: Some("Missing".to_string()),
                            ..Default::default()
                        },
                    },
                ],
            },
        },
    )
    .await
    .unwrap();
    assert!(!bad_patch.ok);
    let after_rollback = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanShow {
            node_id: Some(leaf_id),
        },
    )
    .await
    .unwrap()
    .data
    .unwrap();
    assert_eq!(after_rollback["title"], "Token validator");

    // Attach switches focus from root to leaf, and detach clears it.
    let attached = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanAttach { node_id: leaf_id },
    )
    .await
    .unwrap();
    assert!(attached.ok, "{:?}", attached.error);
    let cur = correlate::send_control(&sock, pty_id, ControlRequest::PlanCurrent)
        .await
        .unwrap();
    assert_eq!(cur.data.unwrap()["id"], leaf_id.to_string());

    let detached =
        correlate::send_control(&sock, pty_id, ControlRequest::PlanDetach { node_id: None })
            .await
            .unwrap();
    assert!(detached.ok, "{:?}", detached.error);
    let cur_after = correlate::send_control(&sock, pty_id, ControlRequest::PlanCurrent)
        .await
        .unwrap();
    assert!(!cur_after.ok);

    listener_task.abort();
    let _ = std::fs::remove_file(&sock);
}

#[tokio::test]
async fn control_socket_sets_and_clears_the_agent_terminal_name() {
    let pool = fresh_pool().await;
    let pty_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO pty_sessions (id, repo, working_dir, state, created_at) \
         VALUES ($1, 'r', '/tmp', 'live', NOW())",
    )
    .bind(pty_id)
    .execute(&pool)
    .await
    .unwrap();

    let sock = tmp_sock();
    let socket_path = sock.clone();
    let listener_pool = pool.clone();
    let listener_task = tokio::spawn(async move {
        let _ = correlate::run(listener_pool, socket_path).await;
    });
    wait_for_socket(&sock).await;

    // Set trims whitespace and echoes the stored value.
    let set = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::SessionNameSet {
            name: Some("  ingest batcher refactor  ".to_string()),
            focus: false,
        },
    )
    .await
    .unwrap();
    assert!(set.ok, "{:?}", set.error);
    assert_eq!(set.data.unwrap()["agent_label"], "ingest batcher refactor");

    let stored: Option<String> =
        sqlx::query_scalar("SELECT agent_label FROM pty_sessions WHERE id = $1")
            .bind(pty_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(stored.as_deref(), Some("ingest batcher refactor"));

    let shown = correlate::send_control(&sock, pty_id, ControlRequest::SessionNameGet)
        .await
        .unwrap();
    assert_eq!(
        shown.data.unwrap()["agent_label"],
        "ingest batcher refactor"
    );

    // Over-long names are refused, not truncated.
    let too_long = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::SessionNameSet {
            name: Some("x".repeat(101)),
            focus: false,
        },
    )
    .await
    .unwrap();
    assert!(!too_long.ok);

    // Clear removes it.
    let cleared = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::SessionNameSet {
            name: None,
            focus: false,
        },
    )
    .await
    .unwrap();
    assert!(cleared.ok);
    let stored: Option<String> =
        sqlx::query_scalar("SELECT agent_label FROM pty_sessions WHERE id = $1")
            .bind(pty_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(stored, None);

    listener_task.abort();
    let _ = std::fs::remove_file(&sock);
}

async fn insert_live_pty(pool: &sulion::db::Pool) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO pty_sessions (id, repo, working_dir, state, created_at) \
         VALUES ($1, 'r', '/tmp', 'live', NOW())",
    )
    .bind(id)
    .execute(pool)
    .await
    .unwrap();
    id
}

async fn agent_names(pool: &sulion::db::Pool, id: Uuid) -> (Option<String>, Option<String>) {
    sqlx::query_as("SELECT agent_label, agent_task FROM pty_sessions WHERE id = $1")
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
}

fn names(focus: &str, task: Option<&str>) -> (Option<String>, Option<String>) {
    (Some(focus.to_string()), task.map(str::to_string))
}

#[tokio::test]
async fn later_names_become_the_task_and_keep_the_focus() {
    let pool = fresh_pool().await;
    let pty_id = insert_live_pty(&pool).await;
    let sock = tmp_sock();
    let socket_path = sock.clone();
    let listener_pool = pool.clone();
    let listener_task = tokio::spawn(async move {
        let _ = correlate::run(listener_pool, socket_path).await;
    });
    wait_for_socket(&sock).await;

    for (name, focus, expected) in [
        (
            "add tutorial flags",
            false,
            names("add tutorial flags", None),
        ),
        (
            "commit and push",
            false,
            names("add tutorial flags", Some("commit and push")),
        ),
        ("fix CI", false, names("add tutorial flags", Some("fix CI"))),
        // Repeating the focus ends the side task.
        (
            "add tutorial flags",
            false,
            names("add tutorial flags", None),
        ),
        ("fix CI", false, names("add tutorial flags", Some("fix CI"))),
        ("rework onboarding", true, names("rework onboarding", None)),
    ] {
        let response = correlate::send_control(
            &sock,
            pty_id,
            ControlRequest::SessionNameSet {
                name: Some(name.to_string()),
                focus,
            },
        )
        .await
        .unwrap();
        assert!(response.ok, "{:?}", response.error);
        assert_eq!(agent_names(&pool, pty_id).await, expected, "after {name}");
    }

    listener_task.abort();
    let _ = std::fs::remove_file(&sock);
}

#[tokio::test]
async fn agent_names_follow_the_conversation() {
    let pool = fresh_pool().await;
    let first = insert_live_pty(&pool).await;
    let resumed = insert_live_pty(&pool).await;
    let conversation = Uuid::new_v4();
    let correlate_to = |pty_id, session_uuid| correlate::CorrelateMsg {
        pty_id,
        session_uuid,
        agent: "claude-code".to_string(),
    };

    // A name set before correlation survives it, and so does a repeat.
    sqlx::query("UPDATE pty_sessions SET agent_label = 'focus', agent_task = 'task' WHERE id = $1")
        .bind(first)
        .execute(&pool)
        .await
        .unwrap();
    for _ in 0..2 {
        correlate::apply(&pool, &correlate_to(first, conversation))
            .await
            .unwrap();
        assert_eq!(
            agent_names(&pool, first).await,
            names("focus", Some("task"))
        );
    }

    // Resuming in another terminal brings the names along.
    correlate::apply(&pool, &correlate_to(resumed, conversation))
        .await
        .unwrap();
    assert_eq!(
        agent_names(&pool, resumed).await,
        names("focus", Some("task"))
    );

    // A new conversation in that terminal starts without them.
    correlate::apply(&pool, &correlate_to(resumed, Uuid::new_v4()))
        .await
        .unwrap();
    assert_eq!(agent_names(&pool, resumed).await, (None, None));
}

#[tokio::test]
async fn capability_tree_enforces_hierarchy_states_rollups_filtering_and_conversion() {
    let pool = fresh_pool().await;
    let pty_id = insert_live_pty(&pool).await;
    let sock = tmp_sock();
    let socket_path = sock.clone();
    let listener_pool = pool.clone();
    let listener_task = tokio::spawn(async move {
        let _ = correlate::run(listener_pool, socket_path).await;
    });
    wait_for_socket(&sock).await;

    // Build capability hierarchy: Product -> UI -> Rendering -> Distance Drawing.
    let product = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanCreateNode {
            input: CreateNodeInput {
                kind: NodeKind::Capability,
                title: "Product".to_string(),
                body: "Top-level product map.".to_string(),
                state: Some(NodeState::Active),
                ..Default::default()
            },
        },
    )
    .await
    .unwrap();
    assert!(product.ok, "{:?}", product.error);
    let product_id: Uuid = product.data.unwrap()["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();

    let ui_id: Uuid = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanCreateNode {
            input: CreateNodeInput {
                parent_id: Some(product_id),
                kind: NodeKind::Capability,
                title: "UI".to_string(),
                state: Some(NodeState::Active),
                ..Default::default()
            },
        },
    )
    .await
    .unwrap()
    .data
    .unwrap()["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();

    let rendering_id: Uuid = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanCreateNode {
            input: CreateNodeInput {
                parent_id: Some(ui_id),
                kind: NodeKind::Capability,
                title: "Rendering".to_string(),
                state: Some(NodeState::Active),
                ..Default::default()
            },
        },
    )
    .await
    .unwrap()
    .data
    .unwrap()["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();

    let distance_view = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanCreateNode {
            input: CreateNodeInput {
                parent_id: Some(rendering_id),
                kind: NodeKind::Capability,
                title: "Distance Drawing".to_string(),
                body: "Renders interactive distance overlays.".to_string(),
                state: Some(NodeState::Active),
                ..Default::default()
            },
        },
    )
    .await
    .unwrap()
    .data
    .unwrap();
    let distance_id: Uuid = distance_view["id"].as_str().unwrap().parse().unwrap();
    assert_eq!(distance_view["kind"], "capability");
    assert_eq!(distance_view["dispatchable"], false);

    // Capabilities reject task-only states (`ready`, `done`).
    for bad_state in [NodeState::Ready, NodeState::Done] {
        let bad = correlate::send_control(
            &sock,
            pty_id,
            ControlRequest::PlanCreateNode {
                input: CreateNodeInput {
                    parent_id: Some(rendering_id),
                    kind: NodeKind::Capability,
                    title: "Invalid Cap".to_string(),
                    state: Some(bad_state),
                    ..Default::default()
                },
            },
        )
        .await
        .unwrap();
        assert!(!bad.ok);
        assert!(bad.error.as_deref().unwrap_or("").contains("not valid"));

        let bad_edit = correlate::send_control(
            &sock,
            pty_id,
            ControlRequest::PlanEditNode {
                node_id: Some(distance_id),
                input: EditNodeInput {
                    state: Some(bad_state),
                    ..Default::default()
                },
            },
        )
        .await
        .unwrap();
        assert!(!bad_edit.ok);
    }

    // Empty capability tree shows 0/0 leaves and zero ready nodes.
    let empty_tree = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanTree {
            node_id: None,
            include_closed: false,
        },
    )
    .await
    .unwrap()
    .data
    .unwrap();
    let prod_row = empty_tree
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["id"] == product_id.to_string())
        .unwrap();
    assert_eq!(prod_row["kind"], "capability");
    assert_eq!(prod_row["total_leaves"], 0);
    assert_eq!(prod_row["done_leaves"], 0);

    let ready_empty =
        correlate::send_control(&sock, pty_id, ControlRequest::PlanReady { root_id: None })
            .await
            .unwrap()
            .data
            .unwrap();
    assert!(ready_empty.as_array().unwrap().is_empty());

    // Attach task slices under Distance Drawing.
    let done_task_id: Uuid = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanCreateNode {
            input: CreateNodeInput {
                parent_id: Some(distance_id),
                title: "Ruler primitive".to_string(),
                state: Some(NodeState::Done),
                ..Default::default()
            },
        },
    )
    .await
    .unwrap()
    .data
    .unwrap()["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();

    let ready_task_id: Uuid = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanCreateNode {
            input: CreateNodeInput {
                parent_id: Some(distance_id),
                title: "Unit-aware labels".to_string(),
                state: Some(NodeState::Ready),
                ..Default::default()
            },
        },
    )
    .await
    .unwrap()
    .data
    .unwrap()["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();

    // A capability cannot be created or moved under a task.
    let bad_nest = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanCreateNode {
            input: CreateNodeInput {
                parent_id: Some(ready_task_id),
                kind: NodeKind::Capability,
                title: "Sub-capability".to_string(),
                state: Some(NodeState::Draft),
                ..Default::default()
            },
        },
    )
    .await
    .unwrap();
    assert!(!bad_nest.ok);
    assert!(bad_nest
        .error
        .as_deref()
        .unwrap_or("")
        .contains("cannot be nested under a task"));

    let bad_move = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanMoveNode {
            node_id: distance_id,
            input: MoveNodeInput {
                parent_id: Some(ready_task_id),
                ..Default::default()
            },
        },
    )
    .await
    .unwrap();
    assert!(!bad_move.ok);

    // Move a task with a descendant? Wait: test moving a standalone capability under a task.
    let stray_cap_id: Uuid = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanCreateNode {
            input: CreateNodeInput {
                kind: NodeKind::Capability,
                title: "Stray cap".to_string(),
                state: Some(NodeState::Draft),
                ..Default::default()
            },
        },
    )
    .await
    .unwrap()
    .data
    .unwrap()["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let bad_move_cap = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanMoveNode {
            node_id: stray_cap_id,
            input: MoveNodeInput {
                parent_id: Some(ready_task_id),
                ..Default::default()
            },
        },
    )
    .await
    .unwrap();
    assert!(!bad_move_cap.ok);
    assert!(bad_move_cap
        .error
        .as_deref()
        .unwrap_or("")
        .contains("cannot be nested under a task"));

    // Default tree hides `done` tasks directly under a capability, while preserving rollups (1/2).
    let default_tree = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanTree {
            node_id: Some(product_id),
            include_closed: false,
        },
    )
    .await
    .unwrap()
    .data
    .unwrap();
    let ids: Vec<&str> = default_tree
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["id"].as_str().unwrap())
        .collect();
    assert!(ids.contains(&distance_id.to_string().as_str()));
    assert!(ids.contains(&ready_task_id.to_string().as_str()));
    assert!(
        !ids.contains(&done_task_id.to_string().as_str()),
        "done task directly under capability should be hidden in default tree"
    );
    let dist_row = default_tree
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["id"] == distance_id.to_string())
        .unwrap();
    assert_eq!(dist_row["total_leaves"], 2);
    assert_eq!(dist_row["done_leaves"], 1);

    // `tree --all` reveals the done child task, and `show` lists all children.
    let all_tree = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanTree {
            node_id: Some(product_id),
            include_closed: true,
        },
    )
    .await
    .unwrap()
    .data
    .unwrap();
    assert!(all_tree
        .as_array()
        .unwrap()
        .iter()
        .any(|n| n["id"] == done_task_id.to_string()));

    let show_dist = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanShow {
            node_id: Some(distance_id),
        },
    )
    .await
    .unwrap()
    .data
    .unwrap();
    assert_eq!(show_dist["children"].as_array().unwrap().len(), 2);

    // Mark the second task done too: capability stays visible in default tree with 2/2 done!
    assert!(
        correlate::send_control(
            &sock,
            pty_id,
            ControlRequest::PlanEditNode {
                node_id: Some(ready_task_id),
                input: EditNodeInput {
                    state: Some(NodeState::Done),
                    ..Default::default()
                },
            },
        )
        .await
        .unwrap()
        .ok
    );

    let all_done_tree = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanTree {
            node_id: Some(product_id),
            include_closed: false,
        },
    )
    .await
    .unwrap()
    .data
    .unwrap();
    let dist_after = all_done_tree
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["id"] == distance_id.to_string())
        .expect("capability stays visible even when 2/2 child tasks are done");
    assert_eq!(dist_after["total_leaves"], 2);
    assert_eq!(dist_after["done_leaves"], 2);
    assert_eq!(all_done_tree.as_array().unwrap().len(), 4);

    // Kind conversion checks:
    // 1. Converting capability with non-canceled capability children to task is refused.
    let bad_conv = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanEditNode {
            node_id: Some(rendering_id),
            input: EditNodeInput {
                kind: Some(NodeKind::Task),
                ..Default::default()
            },
        },
    )
    .await
    .unwrap();
    assert!(!bad_conv.ok);

    // 2. Converting leaf capability (active) -> task maps active -> in_progress, and back -> active.
    let conv_to_task = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanEditNode {
            node_id: Some(stray_cap_id),
            input: EditNodeInput {
                state: Some(NodeState::Active),
                ..Default::default()
            },
        },
    )
    .await
    .unwrap();
    assert!(conv_to_task.ok);
    let as_task = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanEditNode {
            node_id: Some(stray_cap_id),
            input: EditNodeInput {
                kind: Some(NodeKind::Task),
                ..Default::default()
            },
        },
    )
    .await
    .unwrap();
    assert!(as_task.ok, "{:?}", as_task.error);
    let as_task_val = as_task.data.unwrap();
    assert_eq!(as_task_val["kind"], "task");
    assert_eq!(as_task_val["state"], "in_progress");

    let back_to_cap = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanEditNode {
            node_id: Some(stray_cap_id),
            input: EditNodeInput {
                kind: Some(NodeKind::Capability),
                ..Default::default()
            },
        },
    )
    .await
    .unwrap();
    assert!(back_to_cap.ok, "{:?}", back_to_cap.error);
    let back_val = back_to_cap.data.unwrap();
    assert_eq!(back_val["kind"], "capability");
    assert_eq!(back_val["state"], "active");

    // 3. Converting done task -> capability without explicit state is rejected.
    let bad_done_conv = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanEditNode {
            node_id: Some(done_task_id),
            input: EditNodeInput {
                kind: Some(NodeKind::Capability),
                ..Default::default()
            },
        },
    )
    .await
    .unwrap();
    assert!(!bad_done_conv.ok);

    // 4. Even after canceling its capability child, converting a capability to a task is refused.
    let cancel_dist = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanEditNode {
            node_id: Some(distance_id),
            input: EditNodeInput {
                state: Some(NodeState::Canceled),
                ..Default::default()
            },
        },
    )
    .await
    .unwrap();
    assert!(cancel_dist.ok, "{:?}", cancel_dist.error);
    let bad_conv_canceled_child = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanEditNode {
            node_id: Some(rendering_id),
            input: EditNodeInput {
                kind: Some(NodeKind::Task),
                ..Default::default()
            },
        },
    )
    .await
    .unwrap();
    assert!(!bad_conv_canceled_child.ok);

    // 5. Converting a task with an active plan worktree to a capability is refused.
    let wt_task_id: Uuid = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanCreateNode {
            input: CreateNodeInput {
                kind: NodeKind::Task,
                title: "Task with worktree".to_string(),
                state: Some(NodeState::InProgress),
                ..Default::default()
            },
        },
    )
    .await
    .unwrap()
    .data
    .unwrap()["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let repo_name: String = sqlx::query_scalar("SELECT repo_name FROM plan_nodes WHERE id = $1")
        .bind(wt_task_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO workspaces (id, repo_name, kind, path, state, plan_node_id) \
         VALUES ($1, $2, 'worktree', '/tmp/wt-test', 'active', $3)",
    )
    .bind(Uuid::new_v4())
    .bind(&repo_name)
    .bind(wt_task_id)
    .execute(&pool)
    .await
    .unwrap();
    let bad_wt_conv = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanEditNode {
            node_id: Some(wt_task_id),
            input: EditNodeInput {
                kind: Some(NodeKind::Capability),
                ..Default::default()
            },
        },
    )
    .await
    .unwrap();
    assert!(!bad_wt_conv.ok);
    assert!(bad_wt_conv
        .error
        .as_deref()
        .unwrap_or("")
        .contains("active plan worktree"));

    listener_task.abort();
    let _ = std::fs::remove_file(&sock);
}
