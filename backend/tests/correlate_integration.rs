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
use sulion::plans::{BranchPlanInput, NewPhase, UpdatePhaseInput, UpdatePlanInput};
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
         plan_events, plan_attachments, plan_phases, plans, session_activity_state, \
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
async fn control_socket_publishes_plans_and_preserves_explicit_attention() {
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

    let started = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanStart {
            title: "Published work".to_string(),
            summary: "Short durable progress".to_string(),
            guidance: Default::default(),
            phases: vec![
                NewPhase {
                    title: "Build".to_string(),
                    description: "Implement it".to_string(),
                    status: None,
                    size: Some("m".to_string()),
                },
                NewPhase {
                    title: "Verify".to_string(),
                    description: "Test it".to_string(),
                    status: None,
                    size: None,
                },
            ],
            all_pending: false,
        },
    )
    .await
    .unwrap();
    assert!(started.ok, "{:?}", started.error);
    let plan = started.data.unwrap();
    assert_eq!(plan["title"], "Published work");
    assert_eq!(plan["phases"][0]["size"], "m");
    assert_eq!(plan["phases"][1]["size"], serde_json::Value::Null);
    assert_eq!(plan["attachments"][0]["pty_session_id"], pty_id.to_string());
    let plan_id = plan["id"].as_str().unwrap().parse::<Uuid>().unwrap();

    let updated = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanUpdatePhase {
            plan_id: None,
            phase_reference: "1".to_string(),
            input: UpdatePhaseInput {
                assigned_role: None,
                authoring_revision: None,
                title: None,
                description: None,
                status: Some("completed".to_string()),
                status_note: Some("done".to_string()),
                position: None,
                size: None,
            },
        },
    )
    .await
    .unwrap();
    assert!(updated.ok, "{:?}", updated.error);
    assert_eq!(updated.data.unwrap()["phases"][0]["status"], "completed");

    let renamed = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanUpdatePhase {
            plan_id: None,
            phase_reference: "1".to_string(),
            input: UpdatePhaseInput {
                assigned_role: None,
                authoring_revision: None,
                title: Some("Renamed phase".to_string()),
                description: Some("Revised scope".to_string()),
                status: None,
                status_note: None,
                position: None,
                size: None,
            },
        },
    )
    .await
    .unwrap();
    assert!(renamed.ok, "{:?}", renamed.error);
    let renamed_phase = &renamed.data.unwrap()["phases"][0];
    assert_eq!(renamed_phase["title"], "Renamed phase");
    assert_eq!(renamed_phase["description"], "Revised scope");
    assert_eq!(renamed_phase["status"], "completed");
    assert_eq!(renamed_phase["status_note"], "done");
    let history =
        correlate::send_control(&sock, pty_id, ControlRequest::PlanHistory { plan_id: None })
            .await
            .unwrap();
    assert!(history.ok, "{:?}", history.error);
    let history = history.data.unwrap();
    let events = history.as_array().unwrap();
    let rename = &events[0];
    assert_eq!(rename["event_type"], "phase_updated");
    assert_eq!(rename["from_title"], "Build");
    assert_eq!(rename["to_title"], "Renamed phase");
    assert!(
        events[1..]
            .iter()
            .all(|event| event["from_title"].is_null()),
        "only the renaming event carries titles: {events:?}"
    );

    let retitled = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanUpdate {
            plan_id: None,
            input: UpdatePlanInput {
                title: Some("Retitled work".to_string()),
                ..Default::default()
            },
        },
    )
    .await
    .unwrap();
    assert!(retitled.ok, "{:?}", retitled.error);
    let history =
        correlate::send_control(&sock, pty_id, ControlRequest::PlanHistory { plan_id: None })
            .await
            .unwrap();
    let plan_rename = &history.data.unwrap()[0];
    assert_eq!(plan_rename["event_type"], "plan_updated");
    assert_eq!(plan_rename["phase_id"], serde_json::Value::Null);
    assert_eq!(plan_rename["from_title"], "Published work");
    assert_eq!(plan_rename["to_title"], "Retitled work");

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

    let history = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanHistory {
            plan_id: Some(plan_id),
        },
    )
    .await
    .unwrap();
    assert!(history.ok, "{:?}", history.error);
    assert!(history.data.unwrap().as_array().unwrap().len() >= 4);

    listener_task.abort();
    let _ = std::fs::remove_file(&sock);
}

/// A branch covering several parent steps, nested one level deeper, then
/// unwound. The PTY must follow the work down and back up, and the parent must
/// refuse to close while anything is still open beneath it.
#[tokio::test]
async fn control_socket_branches_to_arbitrary_depth_and_returns_to_the_parent() {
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

    let phase = |title: &str| NewPhase {
        title: title.to_string(),
        description: String::new(),
        status: None,
        size: None,
    };
    let root = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanStart {
            title: "Root plan".to_string(),
            summary: String::new(),
            guidance: sulion::plans::PlanGuidance {
                outcome: "Preserve product intent".into(),
                principles: vec!["Consult source evidence".into()],
                assumptions: vec!["The planned mechanism fits".into()],
                boundaries: vec![],
            },
            phases: vec![
                phase("One"),
                phase("Two"),
                phase("Three"),
                phase("Four"),
                phase("Five"),
                phase("Six"),
            ],
            all_pending: false,
        },
    )
    .await
    .unwrap();
    assert!(root.ok, "{:?}", root.error);
    let root_plan = root.data.unwrap();
    let root_id = root_plan["id"].as_str().unwrap().parse::<Uuid>().unwrap();
    assert_eq!(root_plan["depth"], 0);
    assert_eq!(root_plan["outcome"], "Preserve product intent");
    assert_eq!(root_plan["root_plan_id"], root_plan["id"]);

    // Phase 4 is where the agent gets stuck.
    let blocked = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanUpdatePhase {
            plan_id: None,
            phase_reference: "4".to_string(),
            input: UpdatePhaseInput {
                assigned_role: None,
                authoring_revision: None,
                status: Some("blocked".to_string()),
                status_note: Some("needs a prerequisite".to_string()),
                title: None,
                description: None,
                position: None,
                size: None,
            },
        },
    )
    .await
    .unwrap();
    assert!(blocked.ok, "{:?}", blocked.error);

    let branched = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanBranch {
            plan_id: None,
            input: BranchPlanInput {
                title: "Cover four through six".to_string(),
                summary: "Span branch".to_string(),
                guidance: Default::default(),
                phases: vec![phase("Diagnose"), phase("Fix")],
                all_pending: false,
                parent_phase_refs: vec!["4".to_string(), "5".to_string(), "6".to_string()],
                note: Some("prerequisite work".to_string()),
            },
        },
    )
    .await
    .unwrap();
    assert!(branched.ok, "{:?}", branched.error);
    let branch = branched.data.unwrap();
    let branch_id = branch["id"].as_str().unwrap().parse::<Uuid>().unwrap();
    assert_eq!(branch["depth"], 1);
    assert_eq!(branch["parent_plan_id"], root_plan["id"]);
    assert_eq!(branch["root_plan_id"], root_plan["id"]);
    assert_eq!(branch["anchor_phase_ids"].as_array().unwrap().len(), 3);
    assert_eq!(branch["ancestors"].as_array().unwrap().len(), 1);
    assert_eq!(
        branch["ancestors"][0]["principles"],
        serde_json::json!(["Consult source evidence"])
    );
    // The branch takes the PTY with it.
    assert_eq!(
        branch["attachments"][0]["pty_session_id"],
        pty_id.to_string()
    );

    // Anchors that had not started are now under way; the blocked one is left
    // exactly as the agent set it.
    let parent = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanShow {
            plan_id: Some(root_id),
        },
    )
    .await
    .unwrap();
    let parent_plan = parent.data.unwrap();
    assert_eq!(parent_plan["phases"][3]["status"], "blocked");
    assert_eq!(parent_plan["phases"][4]["status"], "in_progress");
    assert_eq!(parent_plan["phases"][5]["status"], "in_progress");
    assert_eq!(parent_plan["branches"].as_array().unwrap().len(), 1);

    // Branch off the branch.
    let deeper = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanBranch {
            plan_id: None,
            input: BranchPlanInput {
                title: "Sub-sub plan".to_string(),
                phases: vec![phase("Dig")],
                ..Default::default()
            },
        },
    )
    .await
    .unwrap();
    assert!(deeper.ok, "{:?}", deeper.error);
    let deep = deeper.data.unwrap();
    assert_eq!(deep["depth"], 2);
    assert_eq!(deep["ancestors"].as_array().unwrap().len(), 2);
    assert_eq!(deep["root_plan_id"], root_plan["id"]);

    let tree = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanTree {
            plan_id: Some(root_id),
        },
    )
    .await
    .unwrap();
    assert!(tree.ok, "{:?}", tree.error);
    assert_eq!(tree.data.unwrap().as_array().unwrap().len(), 3);

    // The root cannot close out from under its open descendants.
    let premature = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanUpdate {
            plan_id: Some(root_id),
            input: UpdatePlanInput {
                status: Some("completed".to_string()),
                skip_remaining: true,
                ..Default::default()
            },
        },
    )
    .await
    .unwrap();
    assert!(!premature.ok);
    assert!(premature.error.unwrap().contains("open branch"));

    // Returning pops one level at a time.
    let popped = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanUpdate {
            plan_id: None,
            input: UpdatePlanInput {
                status: Some("completed".to_string()),
                skip_remaining: true,
                require_branch: true,
                ..Default::default()
            },
        },
    )
    .await
    .unwrap();
    assert!(popped.ok, "{:?}", popped.error);
    let current = correlate::send_control(&sock, pty_id, ControlRequest::PlanCurrent)
        .await
        .unwrap();
    assert_eq!(current.data.unwrap()["id"], branch_id.to_string());

    let popped_again = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanUpdate {
            plan_id: None,
            input: UpdatePlanInput {
                status: Some("completed".to_string()),
                skip_remaining: true,
                require_branch: true,
                ..Default::default()
            },
        },
    )
    .await
    .unwrap();
    assert!(popped_again.ok, "{:?}", popped_again.error);
    let back_on_root = correlate::send_control(&sock, pty_id, ControlRequest::PlanCurrent)
        .await
        .unwrap();
    let root_now = back_on_root.data.unwrap();
    assert_eq!(root_now["id"], root_id.to_string());
    // Completing the branch resolved what phase 4 was blocked on.
    assert_eq!(root_now["phases"][3]["status"], "in_progress");

    // `return` is for branches; a root has no parent to pop to.
    let refused = correlate::send_control(
        &sock,
        pty_id,
        ControlRequest::PlanUpdate {
            plan_id: None,
            input: UpdatePlanInput {
                status: Some("completed".to_string()),
                skip_remaining: true,
                require_branch: true,
                ..Default::default()
            },
        },
    )
    .await
    .unwrap();
    assert!(!refused.ok);
    assert!(refused.error.unwrap().contains("not a branch"));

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
