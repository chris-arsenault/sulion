use serde_json::json;
use sulion::brain::{self, Authority, KnowledgeKind, KnowledgeState, RevisionInput};
use sulion::maintenance::ecosystem::{propose_rollout, ProposeRolloutInput};
use sulion::notifications::{self, CreateNotification, NotificationSeverity};
use uuid::Uuid;

use super::Harness;

#[tokio::test]
async fn notifications_and_maintenance_eligibility_lifecycle() {
    let h = Harness::new().await;

    // Seed three repos in repo_runtime_state:
    // 1. active chris-arsenault repo (eligible)
    // 2. employer excellaco repo (excluded)
    // 3. dormant chris-arsenault repo (excluded)
    for (name, origin, days_ago) in [
        ("sulion", "git@github.com:chris-arsenault/sulion.git", 2_i64),
        ("oig-cdo", "git@github.com:excellaco/oig-cdo.git", 1_i64),
        (
            "old-demo",
            "git@github.com:chris-arsenault/old-demo.git",
            180_i64,
        ),
    ] {
        let resp = h
            .client
            .post(format!("{}/api/repos", h.base))
            .json(&json!({"name": name}))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), reqwest::StatusCode::CREATED);
        let dir = h.repos_root().join(name);
        let commit_ts = (chrono::Utc::now() - chrono::Duration::days(days_ago)).to_rfc3339();
        for args in [
            vec!["config", "user.email", "test@sulion.local"],
            vec!["config", "user.name", "Sulion Test"],
            vec!["remote", "add", "origin", origin],
            vec!["commit", "--allow-empty", "-m", "seed"],
        ] {
            let status = std::process::Command::new("git")
                .current_dir(&dir)
                .env("GIT_AUTHOR_DATE", &commit_ts)
                .env("GIT_COMMITTER_DATE", &commit_ts)
                .args(&args)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?} failed for {name}");
        }
        sqlx::query(
            "UPDATE repo_runtime_state
                SET exists = TRUE,
                    origin_url = $2,
                    head_committed_at = NOW() - make_interval(days => $3),
                    next_status_at = NOW() + INTERVAL '1 hour',
                    next_ci_at = NOW() + INTERVAL '1 hour',
                    next_dora_at = NOW() + INTERVAL '1 hour',
                    next_git_activity_at = NOW() + INTERVAL '1 hour'
              WHERE repo_name = $1",
        )
        .bind(name)
        .bind(origin)
        .bind(days_ago as i32)
        .execute(&h.state.pool)
        .await
        .unwrap();
    }

    // Create notification + verify deduplication updates the same row.
    let n1 = notifications::create_or_update(
        &h.state.pool,
        CreateNotification {
            kind: "package_update_blocked".to_owned(),
            severity: NotificationSeverity::ActionRequired,
            repo_name: Some("sulion".to_owned()),
            workspace_id: None,
            session_uuid: None,
            run_url: None,
            brain_memory_id: None,
            title: "Major bump blocked".to_owned(),
            summary: "react 19 -> 20 broke tests".to_owned(),
            details_json: json!({ "pkg": "react" }),
            dedupe_key: Some("maint:pkg:sulion".to_owned()),
        },
    )
    .await
    .unwrap();
    let n2 = notifications::create_or_update(
        &h.state.pool,
        CreateNotification {
            kind: "package_update_blocked".to_owned(),
            severity: NotificationSeverity::ActionRequired,
            repo_name: Some("sulion".to_owned()),
            workspace_id: None,
            session_uuid: None,
            run_url: None,
            brain_memory_id: None,
            title: "Major bump blocked (updated)".to_owned(),
            summary: "react 19 -> 20 still blocked".to_owned(),
            details_json: json!({ "pkg": "react", "attempt": 2 }),
            dedupe_key: Some("maint:pkg:sulion".to_owned()),
        },
    )
    .await
    .unwrap();
    assert_eq!(n1.id, n2.id);

    // App-state surfaces the open notification.
    let app_state: serde_json::Value = h
        .client
        .get(format!("{}/api/app-state", h.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let notifs = app_state["notifications"].as_array().unwrap();
    assert_eq!(notifs.len(), 1);
    assert_eq!(notifs[0]["title"], "Major bump blocked (updated)");

    // Resolve via REST API and confirm it leaves open app-state notifications.
    let resolved: serde_json::Value = h
        .client
        .post(format!("{}/api/notifications/{}/state", h.base, n1.id))
        .json(&json!({ "state": "resolved" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(resolved["state"], "resolved");

    let list_open: Vec<serde_json::Value> = h
        .client
        .get(format!("{}/api/notifications", h.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(list_open.is_empty());

    // Maintenance status reflects exact eligibility rules.
    let status: serde_json::Value = h
        .client
        .get(format!("{}/api/maintenance/status", h.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let repos = status["repos"].as_array().unwrap();
    let by_name = |name: &str| repos.iter().find(|r| r["repo_name"] == name).unwrap();
    assert_eq!(by_name("sulion")["eligible"], true);
    assert_eq!(by_name("oig-cdo")["eligible"], false);
    assert_eq!(by_name("old-demo")["eligible"], false);

    // Muting sulion flips eligibility to false via REST API.
    let muted_status: serde_json::Value = h
        .client
        .put(format!("{}/api/maintenance/repos/sulion/mute", h.base))
        .json(&json!({ "muted": true, "reason": "release freeze" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let sulion_muted = muted_status["repos"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["repo_name"] == "sulion")
        .unwrap();
    assert_eq!(sulion_muted["eligible"], false);
    assert_eq!(sulion_muted["muted"], true);

    // Propose an ecosystem rollout backed by a Brain memory and pause it via API.
    let memory = brain::save(
        &h.state.pool,
        Uuid::new_v4(),
        None,
        RevisionInput {
            kind: KnowledgeKind::Pattern,
            title: "Fast Rust dev profile and Clippy threshold 25".to_owned(),
            body: "Ported from vellum-and-vector commit 1176ac8a".to_owned(),
            authority: Authority::Observation,
            mandatory: false,
            confidence: Some(0.9),
            repository: None,
            collection_id: None,
            applicability: vec!["rust".to_owned(), "clippy".to_owned()],
            state: KnowledgeState::Active,
            valid_from: None,
            valid_until: None,
            change_reason: None,
            evidence: None,
            relations: None,
        },
        "test",
    )
    .await
    .unwrap();
    let rollout_id = propose_rollout(
        &h.state.pool,
        ProposeRolloutInput {
            brain_memory_id: memory.revision.memory_id,
            source_repo: "vellum-and-vector".to_owned(),
            source_commit: Some("1176ac8a".to_owned()),
            title: "Fast Rust dev profile & Clippy 25".to_owned(),
            summary: "Speed up Rust dev/test builds and relax cognitive complexity threshold"
                .to_owned(),
            instructions: "Add [profile.dev] and update clippy.toml threshold to 25".to_owned(),
            applicability_tags: vec!["rust".to_owned(), "clippy".to_owned()],
        },
    )
    .await
    .unwrap();
    // Deduplication returns the same rollout ID for the same Brain memory.
    let rollout_id_2 = propose_rollout(
        &h.state.pool,
        ProposeRolloutInput {
            brain_memory_id: memory.revision.memory_id,
            source_repo: "vellum-and-vector".to_owned(),
            source_commit: None,
            title: "Duplicate".to_owned(),
            summary: "Duplicate".to_owned(),
            instructions: "Duplicate".to_owned(),
            applicability_tags: vec!["rust".to_owned()],
        },
    )
    .await
    .unwrap();
    assert_eq!(rollout_id, rollout_id_2);

    let paused: serde_json::Value = h
        .client
        .post(format!(
            "{}/api/maintenance/rollouts/{}/status",
            h.base, rollout_id
        ))
        .json(&json!({ "status": "paused", "reason": "hold" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(paused["rollouts"][0]["status"], "paused");
    assert_eq!(paused["rollouts"][0]["pause_reason"], "hold");
}

#[tokio::test]
async fn maintenance_notification_resolve_cleans_worktree_respects_live_pty_and_retries() {
    let h = Harness::new().await;
    let pool = &h.state.pool;

    // Seed a real git repo with an initial commit so worktrees can be created.
    let resp = h
        .client
        .post(format!("{}/api/repos", h.base))
        .json(&json!({"name": "ci-repo"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), reqwest::StatusCode::CREATED);
    let dir = h.repos_root().join("ci-repo");
    for args in [
        vec!["config", "user.email", "test@sulion.local"],
        vec!["config", "user.name", "Sulion Test"],
        vec![
            "remote",
            "add",
            "origin",
            "git@github.com:chris-arsenault/ci-repo.git",
        ],
        vec!["commit", "--allow-empty", "-m", "seed"],
    ] {
        let status = std::process::Command::new("git")
            .current_dir(&dir)
            .args(&args)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?} failed");
    }

    // Create two preserved maintenance worktrees via WorkspaceManager.
    let node_id = h.runtime.node_id();
    let wt1 = h
        .runtime
        .workspace_state()
        .create_worktree_from_ref_owned(
            "ci-repo",
            Uuid::new_v4(),
            "HEAD",
            "main",
            "sulion/maint",
            Some(node_id),
        )
        .await
        .unwrap();
    let wt2 = h
        .runtime
        .workspace_state()
        .create_worktree_from_ref_owned(
            "ci-repo",
            Uuid::new_v4(),
            "HEAD",
            "main",
            "sulion/maint",
            Some(node_id),
        )
        .await
        .unwrap();

    // Seed blocked maintenance runs for both worktrees (2 blocked runs in 24h -> trips breaker).
    let run1 = Uuid::new_v4();
    let run2 = Uuid::new_v4();
    let run_url = "https://github.com/chris-arsenault/ci-repo/actions/runs/999001";
    for (run_id, wid, key) in [
        (run1, wt1.id, format!("ci:ci-repo:{run_url}")),
        (
            run2,
            wt2.id,
            "ci:ci-repo:https://github.com/chris-arsenault/ci-repo/actions/runs/999002".to_owned(),
        ),
    ] {
        sqlx::query(
            "INSERT INTO maintenance_runs (
                 id, bot_kind, repo_name, trigger_reason, trigger_key,
                 workspace_id, status, actions_run_url, finished_at
             )
             VALUES ($1, 'ci_heal', 'ci-repo', 'red CI', $2, $3, 'blocked', $4, NOW())",
        )
        .bind(run_id)
        .bind(&key)
        .bind(wid)
        .bind(run_url)
        .execute(pool)
        .await
        .unwrap();
    }

    // Attach a live PTY to wt2 so resolving wt2's notification MUST preserve wt2.
    let pty_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO pty_sessions (id, repo, workspace_id, working_dir, state, created_at)
         VALUES ($1, 'ci-repo', $2, $3, 'live', NOW())",
    )
    .bind(pty_id)
    .bind(wt2.id)
    .bind(wt2.path.to_string_lossy().as_ref())
    .execute(pool)
    .await
    .unwrap();

    let n1 = notifications::create_or_update(
        pool,
        CreateNotification {
            kind: "ci_heal_blocked".to_owned(),
            severity: NotificationSeverity::ActionRequired,
            repo_name: Some("ci-repo".to_owned()),
            workspace_id: Some(wt1.id),
            session_uuid: None,
            run_url: Some(run_url.to_owned()),
            brain_memory_id: None,
            title: "CI blocked on ci-repo".to_owned(),
            summary: "Secret expired".to_owned(),
            details_json: json!({ "run_id": run1, "bot_kind": "ci_heal" }),
            dedupe_key: Some("maint:ci:ci-repo:1".to_owned()),
        },
    )
    .await
    .unwrap();
    let n2 = notifications::create_or_update(
        pool,
        CreateNotification {
            kind: "ci_heal_blocked".to_owned(),
            severity: NotificationSeverity::ActionRequired,
            repo_name: Some("ci-repo".to_owned()),
            workspace_id: Some(wt2.id),
            session_uuid: None,
            run_url: Some(run_url.to_owned()),
            brain_memory_id: None,
            title: "CI blocked with live PTY".to_owned(),
            summary: "Human investigating".to_owned(),
            details_json: json!({ "run_id": run2, "bot_kind": "ci_heal" }),
            dedupe_key: Some("maint:ci:ci-repo:2".to_owned()),
        },
    )
    .await
    .unwrap();

    // 1. Resolve n2 while a live PTY is attached -> wt2 MUST stay active.
    let resolved_n2: serde_json::Value = h
        .client
        .post(format!("{}/api/notifications/{}/state", h.base, n2.id))
        .json(&json!({ "state": "resolved" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(resolved_n2["state"], "resolved");
    assert_eq!(resolved_n2["workspace_id"], wt2.id.to_string());
    assert!(wt2.path.exists());

    // Once the PTY exits, list_reapable_maintenance_workspaces picks up wt2.
    sqlx::query("UPDATE pty_sessions SET state = 'dead' WHERE id = $1")
        .bind(pty_id)
        .execute(pool)
        .await
        .unwrap();
    let reapable = sulion::maintenance::retry::list_reapable_maintenance_workspaces(pool)
        .await
        .unwrap();
    assert!(reapable.contains(&wt2.id));
    assert!(!reapable.contains(&wt1.id));

    // 2. Retry n1 via POST /api/notifications/:id/retry -> cleans wt1, clears breaker/dedupe, queues retry.
    let retry_resp: serde_json::Value = h
        .client
        .post(format!("{}/api/notifications/{}/retry", h.base, n1.id))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(retry_resp["notification"]["state"], "resolved");
    assert!(retry_resp["notification"]["workspace_id"].is_null());
    assert_eq!(retry_resp["workspace_cleaned"], true);
    assert_eq!(retry_resp["retry_request"]["bot_kind"], "ci_heal");
    assert_eq!(retry_resp["retry_request"]["repo_name"], "ci-repo");
    assert_eq!(retry_resp["retry_request"]["run_url"], run_url);
    assert!(!wt1.path.exists());

    // Breaker is cleared because prior blocked runs were transitioned to 'retried'.
    let breaker = sulion::maintenance::is_breaker_tripped_for(pool, "ci-repo", "ci_heal")
        .await
        .unwrap();
    assert!(
        breaker.is_none(),
        "expected breaker cleared, got {breaker:?}"
    );
}

#[tokio::test]
async fn maintenance_cli_only_records_reports_for_its_running_session() {
    use serde_json::Value;
    let harness = Harness::new().await;
    let pool = &harness.state.pool;
    let root = tempfile::tempdir().unwrap();
    let sock = root.path().join("control.sock");
    let server = tokio::spawn(sulion::correlate::run(pool.clone(), sock.clone()));
    let user = super::insert_test_pty(pool, "fixture", root.path()).await;
    let bot = Uuid::new_v4();
    sqlx::query("INSERT INTO session_owners VALUES ($1,'sulion')")
        .bind(bot)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO pty_sessions(id,repo,working_dir,state) VALUES($1,'fixture','/tmp','live')",
    )
    .bind(bot)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO claude_sessions(session_uuid,agent,owner_id) VALUES($1,'claude-code',$1)",
    )
    .bind(bot)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO maintenance_runs(id,bot_kind,repo_name,trigger_reason,trigger_key,cognition_session_uuid,status)
                 VALUES(gen_random_uuid(),'ci_heal','fixture','fixture','fixture',$1,'running')")
        .bind(bot).execute(pool).await.unwrap();
    let report = |id: Uuid, name: &str, args: Value| {
        let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_sulion"));
        cmd.env_clear()
            .env("SULION_PTY_ID", id.to_string())
            .env("SULION_CORRELATE_SOCK", &sock)
            .args(["maintenance", name, &args.to_string()]);
        async move { cmd.output().await.unwrap() }
    };
    assert!(
        !report(user, "record-summary", json!({"summary":"unrelated"}))
            .await
            .status
            .success()
    );
    for (name, input) in [
        (
            "report-validation",
            json!({"passed":true,"commit_sha":"a".repeat(40),"command":"cargo test"}),
        ),
        (
            "request-attention",
            json!({"title":"Check","summary":"Needs review"}),
        ),
        (
            "record-rollout-decision",
            json!({"outcome":"blocked","note":"review"}),
        ),
        ("record-summary", json!({"summary":"done"})),
    ] {
        let output = report(bot, name, input).await;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let details:Value=sqlx::query_scalar("UPDATE maintenance_runs SET status='blocked' WHERE cognition_session_uuid=$1 RETURNING details_json")
        .bind(bot).fetch_one(pool).await.unwrap();
    assert_eq!(details["validations"][0]["passed"], true);
    assert_eq!(details["attention"]["title"], "Check");
    assert_eq!(details["rollout_decision"]["outcome"], "blocked");
    assert_eq!(details["summary"], "done");
    assert!(!report(bot, "record-summary", json!({"summary":"late"}))
        .await
        .status
        .success());
    server.abort();
}

#[tokio::test]
async fn maintenance_cli_push_supports_iterative_ci_fixes_up_to_cap() {
    use serde_json::Value;

    let harness = Harness::new().await;
    let pool = &harness.state.pool;
    let root = tempfile::tempdir().unwrap();
    let sock = root.path().join("control.sock");
    let server = tokio::spawn(sulion::correlate::run(pool.clone(), sock.clone()));

    let bare = root.path().join("origin.git");
    let work = root.path().join("work");
    let run_git = |cwd: &std::path::Path, args: &[&str]| {
        let out = std::process::Command::new("git")
            .current_dir(cwd)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    };
    assert!(std::process::Command::new("git")
        .args(["init", "--bare", "-b", "main"])
        .arg(&bare)
        .status()
        .unwrap()
        .success());
    assert!(std::process::Command::new("git")
        .args(["clone"])
        .arg(&bare)
        .arg(&work)
        .status()
        .unwrap()
        .success());
    run_git(&work, &["config", "user.name", "Sulion Bot"]);
    run_git(&work, &["config", "user.email", "bot@sulion.local"]);
    std::fs::write(work.join("app.txt"), "v0\n").unwrap();
    run_git(&work, &["add", "."]);
    run_git(&work, &["commit", "-m", "initial"]);
    run_git(&work, &["push", "origin", "main"]);
    let base_sha = run_git(&work, &["rev-parse", "HEAD"]);

    let bot = Uuid::new_v4();
    sqlx::query("INSERT INTO session_owners VALUES ($1,'sulion')")
        .bind(bot)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO pty_sessions(id,repo,working_dir,state) VALUES($1,'fixture',$2,'live')",
    )
    .bind(bot)
    .bind(work.to_string_lossy().as_ref())
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO claude_sessions(session_uuid,agent,owner_id) VALUES($1,'claude-code',$1)",
    )
    .bind(bot)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO maintenance_runs(id,bot_kind,repo_name,trigger_reason,trigger_key,cognition_session_uuid,status,base_sha)
         VALUES(gen_random_uuid(),'ci_heal','fixture','fixture','fixture:push',$1,'running',$2)",
    )
    .bind(bot)
    .bind(&base_sha)
    .execute(pool)
    .await
    .unwrap();

    let run_cli = |args: Vec<String>| {
        let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_sulion"));
        cmd.env_clear()
            .env("SULION_PTY_ID", bot.to_string())
            .env("SULION_CORRELATE_SOCK", &sock)
            .arg("maintenance")
            .args(args);
        async move { cmd.output().await.unwrap() }
    };

    // Commit 1 without validation -> push is blocked, session stays live.
    std::fs::write(work.join("app.txt"), "v1\n").unwrap();
    run_git(&work, &["add", "."]);
    run_git(&work, &["commit", "-m", "fix 1"]);
    let sha1 = run_git(&work, &["rev-parse", "HEAD"]);
    let blocked = run_cli(vec!["push".to_owned()]).await;
    assert!(!blocked.status.success());
    assert!(
        String::from_utf8_lossy(&blocked.stderr).contains("no passing validation"),
        "stderr: {}",
        String::from_utf8_lossy(&blocked.stderr)
    );

    // Push 1, 2, 3 succeed after recording validation for each commit.
    let mut last_sha = sha1;
    for attempt in 1..=3 {
        if attempt > 1 {
            std::fs::write(work.join("app.txt"), format!("v{attempt}\n")).unwrap();
            run_git(&work, &["add", "."]);
            run_git(&work, &["commit", "-m", &format!("fix {attempt}")]);
            last_sha = run_git(&work, &["rev-parse", "HEAD"]);
        }
        let val = run_cli(vec![
            "report-validation".to_owned(),
            json!({"passed": true, "commit_sha": last_sha, "command": "cargo test"}).to_string(),
        ])
        .await;
        assert!(
            val.status.success(),
            "{}",
            String::from_utf8_lossy(&val.stderr)
        );

        let pushed = run_cli(vec!["push".to_owned()]).await;
        assert!(
            pushed.status.success(),
            "push {attempt} failed: {}",
            String::from_utf8_lossy(&pushed.stderr)
        );
        let body: Value = serde_json::from_slice(&pushed.stdout).unwrap();
        assert_eq!(body["pushed"], true);
        assert_eq!(body["pushed_sha"], last_sha);
        assert_eq!(body["pushes_used"], attempt);
        assert_eq!(run_git(&bare, &["rev-parse", "refs/heads/main"]), last_sha);
    }

    // Commit 4 exceeds the 3-push cap per run.
    std::fs::write(work.join("app.txt"), "v4\n").unwrap();
    run_git(&work, &["add", "."]);
    run_git(&work, &["commit", "-m", "fix 4"]);
    let sha4 = run_git(&work, &["rev-parse", "HEAD"]);
    let val4 = run_cli(vec![
        "report-validation".to_owned(),
        json!({"passed": true, "commit_sha": sha4, "command": "cargo test"}).to_string(),
    ])
    .await;
    assert!(val4.status.success());
    let capped = run_cli(vec!["push".to_owned()]).await;
    assert!(!capped.status.success());
    assert!(
        String::from_utf8_lossy(&capped.stderr).contains("push limit reached"),
        "stderr: {}",
        String::from_utf8_lossy(&capped.stderr)
    );
    assert_eq!(run_git(&bare, &["rev-parse", "refs/heads/main"]), last_sha);

    // ci_regression notifications are recognized as retryable ci_heal runs.
    let reg_notif = notifications::create_or_update(
        pool,
        CreateNotification {
            kind: "ci_regression".to_owned(),
            severity: NotificationSeverity::ActionRequired,
            repo_name: Some("fixture".to_owned()),
            workspace_id: None,
            session_uuid: None,
            run_url: Some("https://github.com/chris-arsenault/fixture/actions/runs/555".to_owned()),
            brain_memory_id: None,
            title: "CI regression".to_owned(),
            summary: "Failed CI".to_owned(),
            details_json: json!({}),
            dedupe_key: Some("maint:regression:fixture:test".to_owned()),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        sulion::maintenance::retry::infer_retry_bot_kind(&reg_notif).as_deref(),
        Some("ci_heal")
    );

    server.abort();
}
