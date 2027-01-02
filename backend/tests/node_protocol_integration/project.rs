use super::*;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use sulion::node_protocol::client::{self, NodeClientConfig};
use sulion::plans::dispatch::DispatchLink;
use tokio::io::AsyncWriteExt;

async fn plan_cli(root: &Path, pty: &str, args: &[&str], input: Value) -> Result<Value, String> {
    let mut cmd = tokio::process::Command::new(root.join("sulion"));
    cmd.env_clear()
        .env("SULION_CORRELATE_SOCK", root.join("fixture.sock"))
        .env("SULION_PTY_ID", pty);
    let mut child = cmd
        .arg("plan")
        .arg("--json")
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

fn run_git(dir: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?} failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

fn init_git_repo(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    run_git(dir, &["init", "-b", "main"]);
    run_git(dir, &["config", "user.name", "Test Owner"]);
    run_git(dir, &["config", "user.email", "owner@test"]);
    std::fs::write(dir.join("shared.txt"), "base content\n").unwrap();
    run_git(dir, &["add", "shared.txt"]);
    run_git(dir, &["commit", "-m", "initial commit"]);
}

async fn wait_for_worker(root: &Path, coord_pty: &str, worker_pty: &str, want_dead: bool) -> Value {
    for _ in 0..120 {
        let status = plan_cli(
            root,
            coord_pty,
            &["worker", "status", worker_pty],
            Value::Null,
        )
        .await
        .unwrap();
        let state = status["session"]["state"].as_str().unwrap_or("");
        if want_dead {
            if state == "dead" {
                return status;
            }
        } else if state == "dead" || status["session"]["session_uuid"].is_string() {
            return status;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!(
        "worker {worker_pty} did not reach expected state (want_dead={want_dead}): {:?}",
        std::fs::read_to_string(root.join(format!("{worker_pty}.err")))
    );
}

#[tokio::test]
async fn plan_dispatch_workers_integrate_conflict_abort_and_worktree_reaping_over_paired_node() {
    let pool = fresh_pool().await;
    let (base, state) = start_server(pool.clone()).await;
    let key = generate_keypair();
    pair_and_approve(&base, &state.node_control, &key).await;

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let repo_dir = root.join("game");
    init_git_repo(&repo_dir);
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
    let client = tokio::spawn(client::run_with_key(
        config,
        runtime.clone(),
        Arc::new(key),
        rx,
    ));
    let socket = root.join("fixture.sock");
    let server = tokio::spawn(sulion::correlate::run_with_dispatch(
        pool.clone(),
        socket.clone(),
        DispatchLink::Remote(tx),
    ));
    for _ in 0..100 {
        if socket.exists() && state.node_control.is_connected(DEDICATED_NODE_ID).await {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(state.node_control.is_connected(DEDICATED_NODE_ID).await);

    // Works for the default `personal` tenant: create a live coordinator PTY in `personal`.
    let coord_id = Uuid::new_v4();
    let coord_str = coord_id.to_string();
    sqlx::query(
        "INSERT INTO pty_sessions (id, repo, working_dir, state, created_at) \
         VALUES ($1, 'game', $2, 'live', NOW())",
    )
    .bind(coord_id)
    .bind(repo_dir.to_string_lossy().as_ref())
    .execute(&pool)
    .await
    .unwrap();

    // Build plan tree: root capability + child capability + delivered sibling + 4 ready leaf tasks.
    let root_node = plan_cli(
        root,
        &coord_str,
        &[
            "add",
            "Ship release",
            "--kind",
            "capability",
            "--state",
            "active",
            "--body",
            "Coordinated workers for the living product subsystem.",
            "--attach",
        ],
        Value::Null,
    )
    .await
    .unwrap();
    let root_id = root_node["id"].as_str().unwrap();
    assert_eq!(root_node["kind"], "capability");

    // Add an inherited boundary on root to verify workers see ancestor guidance.
    plan_cli(
        root,
        &coord_str,
        &[
            "entry",
            "add",
            "boundary",
            "Keep commits small and clean",
            "--attribution",
            "user_requirement",
        ],
        Value::Null,
    )
    .await
    .unwrap();

    // Pre-existing delivered sibling task under the capability root.
    plan_cli(
        root,
        &coord_str,
        &[
            "add",
            "Delivered baseline feature",
            "--under",
            root_id,
            "--state",
            "done",
        ],
        Value::Null,
    )
    .await
    .unwrap();

    let clean_leaf = plan_cli(
        root,
        &coord_str,
        &[
            "add",
            "Add feature file",
            "--under",
            root_id,
            "--state",
            "ready",
            "--size",
            "s",
            "--role",
            "implementer",
        ],
        Value::Null,
    )
    .await
    .unwrap();
    let clean_id = clean_leaf["id"].as_str().unwrap();

    let sleep_leaf = plan_cli(
        root,
        &coord_str,
        &[
            "add",
            "Long running probe",
            "--under",
            root_id,
            "--state",
            "ready",
            "--role",
            "tester",
        ],
        Value::Null,
    )
    .await
    .unwrap();
    let sleep_id = sleep_leaf["id"].as_str().unwrap();

    let conflict_leaf = plan_cli(
        root,
        &coord_str,
        &[
            "add",
            "Conflicting change",
            "--under",
            root_id,
            "--state",
            "ready",
        ],
        Value::Null,
    )
    .await
    .unwrap();
    let conflict_id = conflict_leaf["id"].as_str().unwrap();

    let cancel_leaf = plan_cli(
        root,
        &coord_str,
        &[
            "add",
            "Canceled task",
            "--under",
            root_id,
            "--state",
            "ready",
        ],
        Value::Null,
    )
    .await
    .unwrap();
    let cancel_id = cancel_leaf["id"].as_str().unwrap();

    // Capability node cannot be dispatched.
    let err = plan_cli(
        root,
        &coord_str,
        &["dispatch", root_id, "--agent", "claude"],
        Value::Null,
    )
    .await
    .unwrap_err();
    assert!(err.contains("capability"), "{err}");

    // 1. Dispatch clean worker in `personal` tenant -> isolated worktree, commit, clean exit.
    let dispatched = plan_cli(
        root,
        &coord_str,
        &[
            "dispatch",
            clean_id,
            "--agent",
            "claude",
            "--instructions",
            "MODE_COMMIT_CLEAN",
        ],
        Value::Null,
    )
    .await
    .unwrap();
    let clean_pty = dispatched["pty_id"].as_str().unwrap();
    let clean_pty_uuid: Uuid = clean_pty.parse().unwrap();
    let (headless, spawned_by, dispatch_prompt): (bool, Option<Uuid>, Option<String>) =
        sqlx::query_as(
            "SELECT headless, spawned_by_pty_id, dispatch_prompt FROM pty_sessions WHERE id = $1",
        )
        .bind(clean_pty_uuid)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(headless, "dispatched plan worker must be marked headless");
    assert_eq!(
        spawned_by,
        Some(coord_id),
        "dispatched plan worker must record its spawning PTY"
    );
    let dispatch_prompt = dispatch_prompt.expect("dispatch_prompt must be persisted");
    assert!(
        dispatch_prompt.contains("MODE_COMMIT_CLEAN"),
        "dispatch_prompt should include instructions: {dispatch_prompt}"
    );
    assert!(
        dispatch_prompt.contains("## Capability Context"),
        "dispatch_prompt should include assignment context: {dispatch_prompt}"
    );

    let app_state: Value = reqwest::Client::new()
        .get(format!("{base}/api/app-state"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let app_worker = app_state["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == clean_pty)
        .expect("dispatched worker should be present in /api/app-state");
    assert_eq!(app_worker["headless"], true);
    assert_eq!(app_worker["spawned_by_pty_id"], coord_str);
    assert_eq!(app_worker["dispatch_prompt"], dispatch_prompt);

    let clean_ws_id: Uuid = dispatched["workspace_id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let clean_branch = dispatched["branch_name"].as_str().unwrap();
    assert!(clean_branch.starts_with("sulion/plan/"), "{clean_branch}");
    assert_eq!(dispatched["role"], "implementer");

    let status = wait_for_worker(root, &coord_str, clean_pty, true).await;
    assert_eq!(
        status["session"]["exit_code"],
        0,
        "worker stderr: {:?}",
        std::fs::read_to_string(root.join(format!("{clean_pty}.err")))
    );
    assert_eq!(status["session"]["node_id"], clean_id);
    assert_eq!(status["session"]["workspace_id"], clean_ws_id.to_string());
    assert_eq!(status["session"]["branch_name"], clean_branch);

    // Worker ran inside the isolated worktree (not canonical checkout) and saw inherited boundary.
    let worker_pwd = std::fs::read_to_string(root.join(format!("worker-{clean_pty}.pwd")))
        .unwrap()
        .trim()
        .to_string();
    assert_ne!(Path::new(&worker_pwd), repo_dir);
    assert!(Path::new(&worker_pwd).is_dir());
    assert!(!repo_dir.join("feature.txt").exists());

    let worker_node: Value = serde_json::from_slice(
        &std::fs::read(root.join(format!("worker-{clean_pty}.node.json"))).unwrap(),
    )
    .unwrap();
    assert_eq!(worker_node["id"], clean_id);
    assert_eq!(worker_node["state"], "in_progress");
    assert_eq!(
        worker_node["ancestors"][0]["entries"][0]["text"],
        "Keep commits small and clean"
    );
    let worker_args =
        std::fs::read_to_string(root.join(format!("worker-{clean_pty}.args"))).unwrap();
    assert!(
        worker_args.contains("## Capability Context"),
        "expected capability context in worker prompt: {worker_args}"
    );
    assert!(
        worker_args.contains("Coordinated workers for the living product subsystem."),
        "expected ancestor capability body in worker prompt: {worker_args}"
    );
    assert!(
        worker_args.contains("## Existing delivered work in this capability"),
        "expected delivered siblings section in worker prompt: {worker_args}"
    );
    assert!(
        worker_args.contains("- Delivered baseline feature"),
        "expected delivered sibling title in worker prompt: {worker_args}"
    );
    assert!(
        worker_args.contains("keep the parent capability's body up to date"),
        "expected capability update reminder in worker prompt: {worker_args}"
    );

    // `workers` lists the worker and `worker status` exposes timeline operations/turns.
    let workers = plan_cli(
        root,
        &coord_str,
        &["workers", "--root", root_id],
        Value::Null,
    )
    .await
    .unwrap();
    assert!(workers
        .as_array()
        .unwrap()
        .iter()
        .any(|w| w["pty_id"] == clean_pty && w["node_id"] == clean_id));

    let clean_session_uuid: Uuid = status["session"]["session_uuid"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    sqlx::query(
        "INSERT INTO timeline_turns \
            (session_uuid, turn_id, turn_ord, preview, start_timestamp, end_timestamp, \
             duration_ms, event_count, operation_count, thinking_count, markdown) \
         VALUES ($1, 1, 1, 'Add feature', NOW(), NOW(), 0, 1, 1, 0, '')",
    )
    .bind(clean_session_uuid)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO timeline_operations \
            (session_uuid, turn_id, operation_ord, pair_id, name, input, is_error) \
         VALUES ($1, 1, 1, 'op-1', 'bash', $2, false)",
    )
    .bind(clean_session_uuid)
    .bind(json!({"cmd": "cargo test"}))
    .execute(&pool)
    .await
    .unwrap();
    let rich_status = plan_cli(
        root,
        &coord_str,
        &["worker", "status", clean_pty],
        Value::Null,
    )
    .await
    .unwrap();
    assert_eq!(rich_status["operations"][0]["command"], "cargo test");
    assert_eq!(rich_status["latest_turn"]["preview"], "Add feature");

    // Integrate merges worktree branch cleanly into `main`, marks node `done`, and auto-cleans worktree.
    let integrated = plan_cli(
        root,
        &coord_str,
        &["integrate", clean_id, "--note", "Clean merge"],
        Value::Null,
    )
    .await
    .unwrap();
    assert_eq!(integrated["node_id"], clean_id);
    assert_eq!(integrated["merged_branch"], clean_branch);
    assert_eq!(integrated["target_branch"], "main");
    assert_eq!(integrated["workspace_deleted"], true);
    assert_eq!(integrated["node_state"], "done");
    assert!(repo_dir.join("feature.txt").is_file());
    assert_eq!(
        std::fs::read_to_string(repo_dir.join("feature.txt")).unwrap(),
        "shipped from worker\n"
    );
    assert!(
        !Path::new(&worker_pwd).exists(),
        "integrated worktree directory must be auto-cleaned"
    );
    let clean_ws_state: String = sqlx::query_scalar("SELECT state FROM workspaces WHERE id = $1")
        .bind(clean_ws_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(clean_ws_state, "deleted");

    // 2. Live worker: refuse double-dispatch & refuse integrate while live, then interrupt + reap 0-commit worktree.
    let sleep_dispatch = plan_cli(
        root,
        &coord_str,
        &[
            "dispatch",
            sleep_id,
            "--agent",
            "codex",
            "--instructions",
            "MODE_SLEEP",
        ],
        Value::Null,
    )
    .await
    .unwrap();
    let sleep_pty = sleep_dispatch["pty_id"].as_str().unwrap();
    let sleep_ws_id: Uuid = sleep_dispatch["workspace_id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let live_status = wait_for_worker(root, &coord_str, sleep_pty, false).await;
    assert_eq!(
        live_status["session"]["state"],
        "live",
        "sleep worker stderr: {:?}",
        std::fs::read_to_string(root.join(format!("{sleep_pty}.err")))
    );

    // Double-dispatching while claimed must fail.
    assert!(plan_cli(
        root,
        &coord_str,
        &["dispatch", sleep_id, "--agent", "codex"],
        Value::Null,
    )
    .await
    .is_err());

    // Integrating while worker PTY is live must fail.
    let live_int_err = plan_cli(root, &coord_str, &["integrate", sleep_id], Value::Null)
        .await
        .unwrap_err();
    assert!(live_int_err.contains("still live"), "{live_int_err}");

    // Interrupt stops the worker; its idle 0-commit worktree is then reaped by sweep_plan_worktrees_once.
    plan_cli(
        root,
        &coord_str,
        &["worker", "interrupt", sleep_pty],
        Value::Null,
    )
    .await
    .unwrap();
    wait_for_worker(root, &coord_str, sleep_pty, true).await;
    let reaped_empty = runtime
        .workspace_state()
        .sweep_plan_worktrees_once()
        .await
        .unwrap();
    assert_eq!(reaped_empty, 1);
    let sleep_ws_state: String = sqlx::query_scalar("SELECT state FROM workspaces WHERE id = $1")
        .bind(sleep_ws_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(sleep_ws_state, "deleted");

    // 3. Conflict-abort: worker commits conflicting edit to shared.txt while main also edits shared.txt.
    let conflict_dispatch = plan_cli(
        root,
        &coord_str,
        &[
            "dispatch",
            conflict_id,
            "--agent",
            "claude",
            "--instructions",
            "MODE_COMMIT_CONFLICT",
        ],
        Value::Null,
    )
    .await
    .unwrap();
    let conflict_pty = conflict_dispatch["pty_id"].as_str().unwrap();
    let conflict_ws_id: Uuid = conflict_dispatch["workspace_id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let conflict_status = wait_for_worker(root, &coord_str, conflict_pty, true).await;
    assert_eq!(conflict_status["session"]["exit_code"], 0);
    let conflict_pwd = std::fs::read_to_string(root.join(format!("worker-{conflict_pty}.pwd")))
        .unwrap()
        .trim()
        .to_string();

    // Commit a conflicting edit on canonical `main`.
    std::fs::write(repo_dir.join("shared.txt"), "main-side conflict\n").unwrap();
    run_git(&repo_dir, &["add", "shared.txt"]);
    run_git(&repo_dir, &["commit", "-m", "main: conflict edit"]);

    let conflict_err = plan_cli(root, &coord_str, &["integrate", conflict_id], Value::Null)
        .await
        .unwrap_err();
    assert!(conflict_err.contains("merge conflict"), "{conflict_err}");

    // Canonical checkout must be clean (merge aborted cleanly, no MERGE_HEAD).
    assert_eq!(run_git(&repo_dir, &["status", "--porcelain"]), "");
    assert!(!repo_dir.join(".git/MERGE_HEAD").exists());
    assert_eq!(
        std::fs::read_to_string(repo_dir.join("shared.txt")).unwrap(),
        "main-side conflict\n"
    );

    // Conflict node remains in_progress (NOT done) and its unmerged worktree is preserved!
    let conflict_node = plan_cli(root, &coord_str, &["show", conflict_id], Value::Null)
        .await
        .unwrap();
    assert_eq!(conflict_node["state"], "in_progress");
    assert!(Path::new(&conflict_pwd).is_dir());

    // `sweep_plan_worktrees_once` MUST preserve active worktrees that have unmerged commits!
    let swept_unmerged = runtime
        .workspace_state()
        .sweep_plan_worktrees_once()
        .await
        .unwrap();
    assert_eq!(swept_unmerged, 0, "unmerged worktree must be preserved");
    assert!(Path::new(&conflict_pwd).is_dir());
    let conflict_ws_state: String =
        sqlx::query_scalar("SELECT state FROM workspaces WHERE id = $1")
            .bind(conflict_ws_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(conflict_ws_state, "active");

    // 4. Canceled node's worktree (even with unmerged commits!) IS reaped by `sweep_plan_worktrees_once`,
    //    while the active conflict worktree stays preserved.
    let cancel_dispatch = plan_cli(
        root,
        &coord_str,
        &[
            "dispatch",
            cancel_id,
            "--agent",
            "claude",
            "--instructions",
            "MODE_COMMIT_CANCEL",
        ],
        Value::Null,
    )
    .await
    .unwrap();
    let cancel_pty = cancel_dispatch["pty_id"].as_str().unwrap();
    let cancel_ws_id: Uuid = cancel_dispatch["workspace_id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let cancel_status = wait_for_worker(root, &coord_str, cancel_pty, true).await;
    assert_eq!(cancel_status["session"]["exit_code"], 0);
    let cancel_pwd = std::fs::read_to_string(root.join(format!("worker-{cancel_pty}.pwd")))
        .unwrap()
        .trim()
        .to_string();
    assert!(Path::new(&cancel_pwd).is_dir());

    // Before canceling, both unmerged worktrees are preserved.
    assert_eq!(
        runtime
            .workspace_state()
            .sweep_plan_worktrees_once()
            .await
            .unwrap(),
        0
    );

    // Cancel the node -> sweep reaps ONLY the canceled node's worktree.
    plan_cli(
        root,
        &coord_str,
        &["edit", cancel_id, "--state", "canceled"],
        Value::Null,
    )
    .await
    .unwrap();
    let swept_canceled = runtime
        .workspace_state()
        .sweep_plan_worktrees_once()
        .await
        .unwrap();
    assert_eq!(swept_canceled, 1);
    assert!(!Path::new(&cancel_pwd).exists());
    let cancel_ws_state: String = sqlx::query_scalar("SELECT state FROM workspaces WHERE id = $1")
        .bind(cancel_ws_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(cancel_ws_state, "deleted");

    // Conflict worktree is STILL preserved!
    assert!(Path::new(&conflict_pwd).is_dir());
    let conflict_ws_still: String =
        sqlx::query_scalar("SELECT state FROM workspaces WHERE id = $1")
            .bind(conflict_ws_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(conflict_ws_still, "active");

    server.abort();
    client.abort();
}
