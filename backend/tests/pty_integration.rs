#![cfg(feature = "integration-tests")]

//! PTY lifecycle integration tests. Require a test Postgres — gated behind
//! `SULION_TEST_DB`. The supported path is `make test-rust-integration`.

use std::path::PathBuf;
use std::time::Duration;

use sulion::db;
use sulion::pty::{default_shell, read_meta, PtyState, SpawnParams};

mod common;

fn test_db_url() -> Option<String> {
    std::env::var("SULION_TEST_DB").ok()
}

async fn fresh_pool() -> db::Pool {
    let url = test_db_url().expect("SULION_TEST_DB");
    let pool = db::connect(&url).await.expect("connect");
    // Clean slate between tests — they run serially under cargo's default
    // test harness when sharing a DB, but --test-threads=1 is what the
    // runner uses below.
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

async fn wait_for_state(
    pool: &db::Pool,
    id: uuid::Uuid,
    want: PtyState,
    timeout: Duration,
) -> PtyState {
    let deadline = tokio::time::Instant::now() + timeout;
    let mut observed = PtyState::Live;
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(meta)) = read_meta(pool, id).await {
            observed = meta.state;
            if observed == want {
                return observed;
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    observed
}

#[tokio::test]
async fn spawn_persists_row_in_live_state() {
    let pool = fresh_pool().await;
    let mgr = common::devenv_backed_pty_manager(pool.clone()).await;
    let meta = mgr
        .spawn(SpawnParams {
            repo: "testrepo".into(),
            working_dir: PathBuf::from("/tmp"),
            shell: default_shell(),
            ..Default::default()
        })
        .await
        .expect("spawn");

    assert_eq!(meta.state, PtyState::Live);
    let from_db = read_meta(&pool, meta.id).await.unwrap().unwrap();
    assert_eq!(from_db.state, PtyState::Live);
    assert_eq!(from_db.repo, "testrepo");

    // Clean up.
    mgr.delete(meta.id).await.expect("delete");
}

#[tokio::test]
async fn child_exit_transitions_to_dead() {
    let pool = fresh_pool().await;
    let mgr = common::devenv_backed_pty_manager(pool.clone()).await;
    // `/bin/true` exits immediately with code 0.
    let meta = mgr
        .spawn(SpawnParams {
            repo: "test".into(),
            working_dir: PathBuf::from("/tmp"),
            shell: PathBuf::from("/bin/true"),
            ..Default::default()
        })
        .await
        .expect("spawn");

    let observed = wait_for_state(&pool, meta.id, PtyState::Dead, Duration::from_secs(5)).await;
    assert_eq!(observed, PtyState::Dead);
    let from_db = read_meta(&pool, meta.id).await.unwrap().unwrap();
    assert_eq!(from_db.exit_code, Some(0));
    assert!(from_db.ended_at.is_some());
}

#[tokio::test]
async fn delete_terminates_live_session_and_marks_deleted() {
    let pool = fresh_pool().await;
    let mgr = common::devenv_backed_pty_manager(pool.clone()).await;
    // `/bin/sleep 60` stays live long enough for us to kill it.
    let meta = mgr
        .spawn(SpawnParams {
            repo: "test".into(),
            working_dir: PathBuf::from("/tmp"),
            shell: PathBuf::from("/bin/sleep"),
            args: vec!["60".into()],
            ..Default::default()
        })
        .await
        .expect("spawn");

    mgr.delete(meta.id).await.expect("delete");

    let from_db = read_meta(&pool, meta.id).await.unwrap().unwrap();
    assert_eq!(from_db.state, PtyState::Deleted);
    assert!(from_db.ended_at.is_some());
}

#[tokio::test]
async fn list_returns_live_and_dead_but_not_deleted() {
    let pool = fresh_pool().await;
    let mgr = common::devenv_backed_pty_manager(pool.clone()).await;

    // Live
    let live = mgr
        .spawn(SpawnParams {
            repo: "r1".into(),
            working_dir: PathBuf::from("/tmp"),
            shell: PathBuf::from("/bin/sleep"),
            args: vec!["60".into()],
            ..Default::default()
        })
        .await
        .unwrap();

    // Dead (exits immediately)
    let dead = mgr
        .spawn(SpawnParams {
            repo: "r2".into(),
            working_dir: PathBuf::from("/tmp"),
            shell: PathBuf::from("/bin/true"),
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for_state(&pool, dead.id, PtyState::Dead, Duration::from_secs(5)).await;

    // Deleted
    let deleted = mgr
        .spawn(SpawnParams {
            repo: "r3".into(),
            working_dir: PathBuf::from("/tmp"),
            shell: PathBuf::from("/bin/sleep"),
            args: vec!["60".into()],
            ..Default::default()
        })
        .await
        .unwrap();
    mgr.delete(deleted.id).await.unwrap();

    let listed = mgr.list().await.unwrap();
    let ids: Vec<uuid::Uuid> = listed.iter().map(|m| m.id).collect();
    assert!(ids.contains(&live.id), "live should appear");
    assert!(ids.contains(&dead.id), "dead should appear");
    assert!(!ids.contains(&deleted.id), "deleted must not appear");

    mgr.delete(live.id).await.unwrap();
}

#[tokio::test]
async fn upgrade_moves_one_session_and_leaves_neighbours_alone() {
    let pool = fresh_pool().await;
    let (link, events) = sulion::devenv::link::DevenvLink::new();
    let old_server = std::sync::Arc::new(sulion::devenv::server::DevenvServer::with_ident(Some(
        "old-toolset".into(),
    )));
    let new_server = std::sync::Arc::new(sulion::devenv::server::DevenvServer::with_ident(Some(
        "new-toolset".into(),
    )));
    for server in [old_server.clone(), new_server.clone()] {
        let (node_side, devenv_side) = tokio::io::duplex(1024 * 1024);
        tokio::spawn(server.serve(devenv_side));
        tokio::spawn(link.clone().handle_connection(node_side));
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while link.connected_idents().await.len() < 2 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "both devenvs must connect"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    link.set_current_ident(Some("old-toolset".into())).await;
    let mgr = sulion::pty::PtyManager::with_devenv(pool.clone(), link.clone(), events);
    let spawn = |repo: &str| SpawnParams {
        repo: repo.into(),
        working_dir: PathBuf::from("/tmp"),
        shell: PathBuf::from("/bin/sleep"),
        args: vec!["60".into()],
        ..Default::default()
    };
    let a = mgr.spawn(spawn("upgrade-a")).await.expect("spawn a");
    let b = mgr.spawn(spawn("upgrade-b")).await.expect("spawn b");

    // A new toolset arrives; only the explicitly upgraded session moves, and
    // it restarts the launch the caller chose — here a stand-in agent.
    link.set_current_ident(Some("new-toolset".into())).await;
    let relaunch = sulion::pty::UpgradeLaunch {
        shell: PathBuf::from("/bin/sleep"),
        args: vec!["60".into()],
        agent: Some("claude".into()),
    };
    let upgraded = mgr
        .upgrade(a.id, None, None, relaunch.clone())
        .await
        .expect("upgrade a");
    assert_eq!(upgraded.id, a.id);
    let (runtime_agent, runtime_state): (Option<String>, String) = sqlx::query_as(
        "SELECT agent_runtime_agent, agent_runtime_state FROM pty_sessions WHERE id = $1",
    )
    .bind(a.id)
    .fetch_one(&pool)
    .await
    .expect("read agent runtime");
    assert_eq!(runtime_agent.as_deref(), Some("claude"));
    assert_eq!(runtime_state, "starting");

    let ident_of = |id: uuid::Uuid| {
        let pool = pool.clone();
        async move {
            sqlx::query_as::<_, (String, Option<String>)>(
                "SELECT state, devenv_ident FROM pty_sessions WHERE id = $1",
            )
            .bind(id)
            .fetch_one(&pool)
            .await
            .expect("read session row")
        }
    };
    let (a_state, a_ident) = ident_of(a.id).await;
    assert_eq!(a_state, "live");
    assert_eq!(a_ident.as_deref(), Some("new-toolset"));
    let (b_state, b_ident) = ident_of(b.id).await;
    assert_eq!(b_state, "live", "the neighbour must be untouched");
    assert_eq!(b_ident.as_deref(), Some("old-toolset"));

    assert!(new_server.live_session_ids().await.contains(&a.id));
    assert!(!old_server.live_session_ids().await.contains(&a.id));
    assert!(old_server.live_session_ids().await.contains(&b.id));

    // A second upgrade has nothing to do.
    let err = mgr
        .upgrade(a.id, None, None, relaunch)
        .await
        .expect_err("already current");
    assert!(err.to_string().contains("already on the current toolset"));

    mgr.delete(a.id).await.expect("delete a");
    mgr.delete(b.id).await.expect("delete b");
}

#[tokio::test]
async fn spawn_records_the_hosting_devenv_ident() {
    let pool = fresh_pool().await;
    let mgr = common::devenv_backed_pty_manager(pool.clone()).await;
    let meta = mgr
        .spawn(SpawnParams {
            repo: "ident".into(),
            working_dir: PathBuf::from("/tmp"),
            shell: PathBuf::from("/bin/sleep"),
            args: vec!["60".into()],
            ..Default::default()
        })
        .await
        .expect("spawn");

    // The in-process harness devenv announces no identity, so sessions land
    // on the default host — and the row records which devenv serves them.
    let ident: Option<String> =
        sqlx::query_scalar("SELECT devenv_ident FROM pty_sessions WHERE id = $1")
            .bind(meta.id)
            .fetch_one(&pool)
            .await
            .expect("read devenv_ident");
    assert_eq!(ident.as_deref(), Some("default"));

    mgr.delete(meta.id).await.expect("delete");
}

#[tokio::test]
async fn input_echoes_back_through_the_devenv_link() {
    let pool = fresh_pool().await;
    let mgr = common::devenv_backed_pty_manager(pool.clone()).await;
    let meta = mgr
        .spawn(SpawnParams {
            repo: "echo".into(),
            working_dir: PathBuf::from("/tmp"),
            shell: PathBuf::from("/bin/sh"),
            args: vec!["-c".into(), "cat".into()],
            ..Default::default()
        })
        .await
        .expect("spawn");

    let mut output = mgr
        .get(meta.id)
        .await
        .expect("live handle")
        .output
        .subscribe();
    mgr.send_input(meta.id, b"echoed-through-devenv\n".to_vec())
        .await
        .expect("input");

    let mut seen = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !String::from_utf8_lossy(&seen).contains("echoed-through-devenv") {
        let chunk = tokio::time::timeout_at(deadline, output.recv())
            .await
            .expect("output before deadline");
        match chunk {
            Ok(bytes) => seen.extend_from_slice(&bytes),
            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
            Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                panic!("output closed before echo")
            }
        }
    }

    mgr.delete(meta.id).await.expect("delete");
}

#[tokio::test]
async fn pty_id_env_is_propagated_to_shell() {
    let pool = fresh_pool().await;
    let mgr = common::devenv_backed_pty_manager(pool.clone()).await;

    // The shell will write SULION_PTY_ID to a tempfile, exit, and
    // we'll read the file to verify the env var was propagated. Using a
    // file avoids racing the broadcast-channel subscriber against the
    // shell's exit.
    let tmp = std::env::temp_dir().join(format!("sulion-envcheck-{}.txt", uuid::Uuid::new_v4()));
    let tmp_str = tmp.to_string_lossy().into_owned();
    let cmd = format!("printf '%s' \"$SULION_PTY_ID\" > {tmp_str}; exit 0");

    let meta = mgr
        .spawn(SpawnParams {
            repo: "r".into(),
            working_dir: PathBuf::from("/tmp"),
            shell: PathBuf::from("/bin/sh"),
            args: vec!["-c".into(), cmd],
            ..Default::default()
        })
        .await
        .unwrap();

    wait_for_state(&pool, meta.id, PtyState::Dead, Duration::from_secs(5)).await;

    let contents = std::fs::read_to_string(&tmp).expect("read envcheck file");
    let _ = std::fs::remove_file(&tmp);
    assert_eq!(
        contents.trim(),
        meta.id.to_string(),
        "shell should have seen SULION_PTY_ID={}",
        meta.id
    );
}
