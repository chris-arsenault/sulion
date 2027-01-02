#![cfg(feature = "integration-tests")]

//! REST API integration tests: full axum stack, real Postgres, real
//! filesystem for repo scans. Gated on `SULION_TEST_DB`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::http::HeaderMap;
use chrono::{DateTime, Utc};
use serde_json::json;
use sulion::db;
use sulion::node_runtime::NodeRuntime;
use sulion::{app, AppState};
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use uuid::Uuid;

#[path = "rest_integration/brain.rs"]
mod brain;
mod common;
#[path = "rest_integration/maintenance.rs"]
mod maintenance;
#[path = "rest_integration/plan_mcp.rs"]
mod plan_mcp;
#[path = "rest_integration/turn_stream.rs"]
mod turn_stream_tests;

type RetrievalAdminMockSeen = Arc<Mutex<Vec<(Option<String>, serde_json::Value)>>>;

fn test_db_url() -> Option<String> {
    std::env::var("SULION_TEST_DB").ok()
}

async fn fresh_pool() -> db::Pool {
    let url = test_db_url().expect("SULION_TEST_DB");
    let pool = db::connect(&url).await.expect("connect");
    db::run_migrations(&pool).await.expect("migrate");
    sqlx::query(
        "TRUNCATE meta_repo_members, meta_repos, maintenance_retry_requests, notifications, maintenance_repo_settings, \
         maintenance_rollout_targets, maintenance_rollouts, maintenance_runs, \
         brain_observations, brain_reconciliation_reviews, brain_recall_feedback, \
         brain_harness_file_links, brain_memories, brain_episodes, brain_inquiries, \
         brain_recall_events, brain_reviewed_turns, brain_reviewed_plan_events, \
         brain_reviewed_deployments, brain_backfill_state, brain_cognition_sessions, \
         retrieval_embedding_backfills, retrieval_embedding_sources, retrieval_embeddings, \
         plan_events, plan_attachments, plan_node_diagrams, plan_evidence, plan_node_basis, \
         plan_entries, plan_dependencies, plan_embeddings, plan_nodes, repo_arconis_diagrams, \
         session_activity_state, \
         events, ingester_state, claude_sessions, pty_sessions, repos, \
         repo_runtime_state, repo_dirty_paths, dora_deployments, dora_commit_deployments, timeline_session_state, library_entries, \
         future_prompt_session_state, future_prompts, submitted_prompts, \
         workspaces, workspace_dirty_paths \
         RESTART IDENTITY CASCADE",
    )
    .execute(&pool)
    .await
    .expect("truncate test tables");
    pool
}

async fn insert_test_pty(pool: &db::Pool, repo: &str, working_dir: &Path) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO pty_sessions (id, repo, working_dir, state, created_at) \
         VALUES ($1, $2, $3, 'live', NOW())",
    )
    .bind(id)
    .bind(repo)
    .bind(working_dir.to_string_lossy().as_ref())
    .execute(pool)
    .await
    .unwrap();
    id
}

struct Harness {
    base: String,
    state: Arc<AppState>,
    runtime: Arc<NodeRuntime>,
    client: reqwest::Client,
    _tmp_repos: tempfile::TempDir,
}

impl Harness {
    async fn new() -> Self {
        let pool = fresh_pool().await;
        let tmp_repos = tempfile::tempdir().unwrap();
        let (state, runtime) = common::state_with_loopback_node(
            pool,
            tmp_repos.path(),
            &tmp_repos.path().join(".workspaces"),
            &tmp_repos.path().join(".library"),
        )
        .await;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let router = app(state.clone());
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        Self {
            base: format!("http://{addr}"),
            state,
            runtime,
            client: reqwest::Client::new(),
            _tmp_repos: tmp_repos,
        }
    }

    fn repos_root(&self) -> PathBuf {
        self.state.repos_root.clone()
    }

    /// Creates a session and fails with the server's message if it did not.
    ///
    /// Unwrapping `body["id"]` directly reports "unwrap on None" and discards
    /// the error that explains why, which has cost several debugging rounds.
    async fn create_session(&self, body: serde_json::Value) -> serde_json::Value {
        let response = self
            .client
            .post(format!("{}/api/sessions", self.base))
            .json(&body)
            .send()
            .await
            .unwrap();
        let status = response.status();
        let created: serde_json::Value = response.json().await.unwrap();
        assert_eq!(
            status,
            reqwest::StatusCode::CREATED,
            "create session {body} failed: {created}"
        );
        created
    }

    async fn shutdown_sessions(&self) {
        // Through the node, which owns the processes. Deleting through
        // `state.pty` reaped nothing and left the shells running.
        common::shutdown_node_sessions(&self.state).await;
    }
}

#[tokio::test]
async fn legacy_ambient_poll_contracts_are_removed() {
    let h = Harness::new().await;
    for (path, expected) in [
        ("/api/sessions", reqwest::StatusCode::METHOD_NOT_ALLOWED),
        ("/api/repos", reqwest::StatusCode::METHOD_NOT_ALLOWED),
        ("/api/stats", reqwest::StatusCode::NOT_FOUND),
        ("/api/repos/r/git", reqwest::StatusCode::NOT_FOUND),
    ] {
        let resp = h
            .client
            .get(format!("{}{}", h.base, path))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), expected, "{path}");
    }
}

#[tokio::test]
async fn sessions_crud_roundtrip() {
    sessions_crud_with_delete_method(reqwest::Method::DELETE, "").await;
}

#[tokio::test]
async fn sessions_crud_roundtrip_post_delete() {
    sessions_crud_with_delete_method(reqwest::Method::POST, "/delete").await;
}

async fn sessions_crud_with_delete_method(method: reqwest::Method, suffix: &str) {
    let h = Harness::new().await;
    // Create a repo dir so working_dir is valid.
    let repo_name = "testrepo";
    std::fs::create_dir_all(h.repos_root().join(repo_name)).unwrap();

    // POST /api/sessions
    let created = h.create_session(json!({ "repo": repo_name })).await;
    let id = created["id"].as_str().unwrap().parse::<Uuid>().unwrap();
    assert_eq!(created["state"], "live");
    assert_eq!(created["repo"], repo_name);

    // GET /api/app-state is the ambient session/repo/status contract.
    let list: serde_json::Value = h
        .client
        .get(format!("{}/api/app-state", h.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let sessions = list["sessions"].as_array().unwrap();
    assert!(sessions.iter().any(|s| s["id"] == created["id"]));

    let resp = h
        .client
        .request(method, format!("{}/api/sessions/{}{suffix}", h.base, id))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 204);

    // Listing should omit deleted sessions.
    let list: serde_json::Value = h
        .client
        .get(format!("{}/api/app-state", h.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let sessions = list["sessions"].as_array().unwrap();
    assert!(
        !sessions.iter().any(|s| s["id"] == created["id"]),
        "deleted session must not reappear in list"
    );
}

#[tokio::test]
async fn app_state_includes_agent_usage_health_metrics() {
    let h = Harness::new().await;
    let repo_path = h.repos_root().join("usage-repo");
    std::fs::create_dir_all(&repo_path).unwrap();
    let pty_id = insert_test_pty(&h.state.pool, "usage-repo", &repo_path).await;
    let session_uuid = Uuid::new_v4();
    sulion::correlate::apply(
        &h.state.pool,
        &sulion::correlate::CorrelateMsg {
            pty_id,
            session_uuid,
            agent: "codex".to_string(),
        },
    )
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO agent_session_metadata \
            (session_uuid, agent, model, model_context_window) \
         VALUES ($1, 'codex', 'gpt-5.4', 100000)",
    )
    .bind(session_uuid)
    .execute(&h.state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO agent_session_usage \
            (session_uuid, agent, input_tokens, cached_input_tokens, output_tokens, \
             reasoning_output_tokens, total_tokens, context_tokens, model_context_window, \
             last_byte_offset, observed_at) \
         VALUES ($1, 'codex', 11000, 31000, 5000, 1800, 47000, 26000, NULL, 120, NOW())",
    )
    .bind(session_uuid)
    .execute(&h.state.pool)
    .await
    .unwrap();
    let state: serde_json::Value = h
        .client
        .get(format!("{}/api/app-state", h.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let session = state["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|session| session["id"] == pty_id.to_string())
        .unwrap();

    assert_eq!(session["agent_usage"]["total_tokens"], 47_000);
    assert_eq!(session["agent_usage"]["input_tokens"], 11_000);
    assert_eq!(session["agent_usage"]["cached_input_tokens"], 31_000);
    assert_eq!(session["agent_usage"]["cache_write_input_tokens"], 0);
    assert_eq!(session["agent_usage"]["cache_write_1h_input_tokens"], 0);
    assert_eq!(session["agent_usage"]["context_tokens"], 26_000);
    assert_eq!(session["agent_usage"]["model_context_window"], 100_000);
}

#[tokio::test]
async fn meta_repo_crud_and_repo_lifecycle_stay_consistent() {
    let h = Harness::new().await;
    for name in ["alpha", "beta", "gamma"] {
        let response = h
            .client
            .post(format!("{}/api/repos", h.base))
            .json(&json!({ "name": name }))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 201, "create {name}");
    }

    let response = h
        .client
        .post(format!("{}/api/meta-repos", h.base))
        .json(&json!({
            "name": "Platform",
            "members": ["alpha", "beta"],
            "primary_repo_name": "beta"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 201);
    let created: serde_json::Value = response.json().await.unwrap();
    let id = created["id"].as_str().unwrap();
    assert_eq!(created["primary_repo_name"], "beta");
    assert_eq!(created["members"][0]["repo_name"], "alpha");

    let duplicate = h
        .client
        .post(format!("{}/api/meta-repos", h.base))
        .json(&json!({
            "name": "Other",
            "members": ["beta"],
            "primary_repo_name": "beta"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(duplicate.status(), 400);

    let response = h
        .client
        .put(format!("{}/api/meta-repos/{id}", h.base))
        .json(&json!({
            "name": "Platform tools",
            "members": ["alpha", "gamma"],
            "primary_repo_name": "alpha"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let changed: serde_json::Value = response.json().await.unwrap();
    assert_eq!(changed["name"], "Platform tools");

    let response = h
        .client
        .patch(format!("{}/api/repos/alpha", h.base))
        .json(&json!({ "name": "alpha-renamed" }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);

    let state: serde_json::Value = h
        .client
        .get(format!("{}/api/app-state", h.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let group = &state["meta_repos"][0];
    assert_eq!(group["primary_repo_name"], "alpha-renamed");
    assert_eq!(group["members"][0]["repo_name"], "alpha-renamed");

    let response = h
        .client
        .delete(format!("{}/api/repos/alpha-renamed", h.base))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 204);
    let state: serde_json::Value = h
        .client
        .get(format!("{}/api/app-state", h.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let group = &state["meta_repos"][0];
    assert_eq!(group["primary_repo_name"], "gamma");
    assert_eq!(group["members"].as_array().unwrap().len(), 1);

    let response = h
        .client
        .delete(format!("{}/api/meta-repos/{id}", h.base))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 204);
    let state: serde_json::Value = h
        .client
        .get(format!("{}/api/app-state", h.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(state["meta_repos"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn dora_outcome_route_validates_evidence_and_updates_metrics() {
    let h = Harness::new().await;
    let id = Uuid::new_v4();
    let repo_path = h.repos_root().join("dora-app");
    std::fs::create_dir_all(&repo_path).unwrap();
    h.state
        .repo_state
        .upsert_repo("dora-app", &repo_path)
        .await
        .unwrap();
    sqlx::query("INSERT INTO dora_deployments(id, repo_name, source_key, revision, deployed_at, source_url) \
        VALUES ($1, 'dora-app', 'fixture', 'abcd', NOW() - INTERVAL '2 hours', 'https://github.com/acme/app/actions/runs/1')")
        .bind(id).execute(&h.state.pool).await.unwrap();
    let url = format!("{}/api/metrics/deployments/{id}/outcome", h.base);
    let response = h
        .client
        .put(&url)
        .json(&json!({"outcome": "failed"}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::BAD_REQUEST);
    let response = h
        .client
        .put(&url)
        .json(&json!({"outcome": "healthy", "rework": false}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let response: serde_json::Value = response.json().await.unwrap();
    assert_eq!(response["outcome"], "healthy");
    let metrics: serde_json::Value = h
        .client
        .get(format!("{}/api/metrics", h.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let repo = &metrics["dora"]["repos"][0];
    assert_eq!(repo["repo"], "dora-app");
    assert_eq!(repo["change_failure_rate"], 0.0);
    assert_eq!(repo["rework_rate"], 0.0);
    assert!(repo["change_lead_time_hours_p50"].is_null());
    assert!(repo["recent_deployments"].as_array().unwrap().is_empty());
    let summary: serde_json::Value = h
        .client
        .get(format!("{}/api/metrics/dora", h.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(summary["summary"]["deployments"], 1);
    let page: serde_json::Value = h
        .client
        .get(format!("{}/api/metrics/deployments?repo=dora-app", h.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(page["deployments"].as_array().unwrap().len(), 1);
    assert_eq!(page["deployments"][0]["outcome"], "healthy");
    assert!(page["next_cursor"].is_null());
    let invalid = h
        .client
        .get(format!("{}/api/metrics/deployments?before_id={id}", h.base))
        .send()
        .await
        .unwrap();
    assert_eq!(invalid.status(), reqwest::StatusCode::BAD_REQUEST);
    let missing = h
        .client
        .put(format!(
            "{}/api/metrics/deployments/{}/outcome",
            h.base,
            Uuid::new_v4()
        ))
        .json(&json!({"outcome": "healthy"}))
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), reqwest::StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn metrics_endpoint_rolls_up_usage_and_plan_flow() {
    let h = Harness::new().await;
    let repo_path = h.repos_root().join("metrics-repo");
    std::fs::create_dir_all(&repo_path).unwrap();
    let pty_id = insert_test_pty(&h.state.pool, "metrics-repo", &repo_path).await;
    let session_uuid = Uuid::new_v4();
    sulion::correlate::apply(
        &h.state.pool,
        &sulion::correlate::CorrelateMsg {
            pty_id,
            session_uuid,
            agent: "claude-code".to_string(),
        },
    )
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO agent_session_metadata (session_uuid, agent, model) \
         VALUES ($1, 'claude-code', 'claude-opus-5')",
    )
    .bind(session_uuid)
    .execute(&h.state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO agent_session_usage \
            (session_uuid, agent, input_tokens, cached_input_tokens, output_tokens, \
             reasoning_output_tokens, total_tokens, context_tokens, model_context_window, \
             last_byte_offset, observed_at) \
         VALUES ($1, 'claude-code', 1000, 90000, 500, 0, 91500, NULL, NULL, 10, NOW())",
    )
    .bind(session_uuid)
    .execute(&h.state.pool)
    .await
    .unwrap();
    // Yesterday's snapshot: 40_000 total / 39_000 cached, so today's delta
    // is 51_500 total with 51_000 cached.
    sqlx::query(
        "INSERT INTO agent_usage_daily \
            (day, session_uuid, agent, input_tokens, cached_input_tokens, output_tokens, \
             reasoning_output_tokens, total_tokens) \
         VALUES (CURRENT_DATE - 1, $1, 'claude-code', 800, 39000, 200, 0, 40000), \
                (CURRENT_DATE, $1, 'claude-code', 1000, 90000, 500, 0, 91500)",
    )
    .bind(session_uuid)
    .execute(&h.state.pool)
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO agent_model_usage_daily \
            (day, session_uuid, agent, model, input_tokens, cached_input_tokens, \
             output_tokens) \
         VALUES (CURRENT_DATE - 1, $1, 'claude-code', 'claude-opus-5', 800, 39000, 200), \
                (CURRENT_DATE, $1, 'claude-code', 'claude-opus-5', 200, 51000, 300)",
    )
    .bind(session_uuid)
    .execute(&h.state.pool)
    .await
    .unwrap();

    // A session that never correlated to a PTY: attribution must fall back
    // to the transcript project hash (the tsonu-music case).
    let orphan_session = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO claude_sessions (session_uuid, project_hash) \
         VALUES ($1, regexp_replace($2, '[^A-Za-z0-9]', '-', 'g'))",
    )
    .bind(orphan_session)
    .bind(repo_path.to_string_lossy().as_ref())
    .execute(&h.state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO agent_session_metadata (session_uuid, agent, model) \
         VALUES ($1, 'claude-code', 'claude-opus-5')",
    )
    .bind(orphan_session)
    .execute(&h.state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO agent_session_usage \
            (session_uuid, agent, input_tokens, cached_input_tokens, output_tokens, \
             reasoning_output_tokens, total_tokens, context_tokens, model_context_window, \
             last_byte_offset, observed_at) \
         VALUES ($1, 'claude-code', 100, 8000, 400, 0, 8500, NULL, NULL, 10, NOW())",
    )
    .bind(orphan_session)
    .execute(&h.state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO agent_usage_daily \
            (day, session_uuid, agent, input_tokens, cached_input_tokens, output_tokens, \
             reasoning_output_tokens, total_tokens) \
         VALUES (CURRENT_DATE, $1, 'claude-code', 100, 8000, 400, 0, 8500)",
    )
    .bind(orphan_session)
    .execute(&h.state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO agent_model_usage_daily \
            (day, session_uuid, agent, model, input_tokens, cached_input_tokens, \
             output_tokens) \
         VALUES (CURRENT_DATE, $1, 'claude-code', 'claude-opus-5', 100, 8000, 400)",
    )
    .bind(orphan_session)
    .execute(&h.state.pool)
    .await
    .unwrap();

    // The node owns Git filesystem reads; give the repo a commit and ask the
    // node-side state manager to materialize its activity.
    for git_args in [
        vec!["init", "-q"],
        vec!["config", "user.email", "test@example.com"],
        vec!["config", "user.name", "Test"],
        vec!["commit", "-q", "--allow-empty", "-m", "metrics probe"],
    ] {
        let status = std::process::Command::new("git")
            .arg("-C")
            .arg(&repo_path)
            .args(&git_args)
            .status()
            .unwrap();
        assert!(status.success(), "git {git_args:?} failed");
    }
    h.runtime.repo_state().sync_repos_once().await.unwrap();
    h.runtime
        .repo_state()
        .upsert_repo("metrics-repo", &repo_path)
        .await
        .unwrap();
    h.runtime.repo_state().reconcile_due_once(1).await.unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let (materialized, error): (bool, Option<String>) = sqlx::query_as(
            "SELECT git_activity_json IS NOT NULL, git_activity_error \
               FROM repo_runtime_state WHERE repo_name = 'metrics-repo'",
        )
        .fetch_one(&h.state.pool)
        .await
        .unwrap();
        if materialized {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "node Git activity scan failed: {error:?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    std::fs::rename(
        &repo_path,
        h.repos_root().join(".metrics-repo-control-cannot-read"),
    )
    .unwrap();

    let actor = sulion::plans::PlanActor::user();
    let plan = sulion::plans::create_node(
        &h.state.pool,
        sulion::plans::CreateNodeInput {
            repo_name: "metrics-repo".to_string(),
            title: "Flow plan".to_string(),
            ..Default::default()
        },
        &actor,
    )
    .await
    .unwrap();
    sulion::plans::create_node(
        &h.state.pool,
        sulion::plans::CreateNodeInput {
            repo_name: "metrics-repo".to_string(),
            parent_id: Some(plan.id),
            title: "Build".to_string(),
            size: Some("l".to_string()),
            state: Some(sulion::plans::NodeState::InProgress),
            ..Default::default()
        },
        &actor,
    )
    .await
    .unwrap();
    sulion::plans::create_node(
        &h.state.pool,
        sulion::plans::CreateNodeInput {
            repo_name: "metrics-repo".to_string(),
            parent_id: Some(plan.id),
            title: "Verify".to_string(),
            state: Some(sulion::plans::NodeState::Ready),
            ..Default::default()
        },
        &actor,
    )
    .await
    .unwrap();

    let metrics: serde_json::Value = h
        .client
        .get(format!("{}/api/metrics", h.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    assert_eq!(metrics["usage"]["all_time"]["input_tokens"], 1_100);
    assert_eq!(metrics["usage"]["all_time"]["cached_input_tokens"], 98_000);
    assert_eq!(metrics["usage"]["all_time"]["output_tokens"], 900);
    assert_eq!(metrics["usage"]["today"]["input_tokens"], 300);
    assert_eq!(metrics["usage"]["today"]["cached_input_tokens"], 59_000);
    assert_eq!(metrics["usage"]["today"]["output_tokens"], 700);
    assert_eq!(
        metrics["usage"]["today"],
        metrics["usage"]["daily"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()
            .clone()
            .as_object()
            .map(|row| {
                let mut usage = row.clone();
                usage.remove("day");
                serde_json::Value::Object(usage)
            })
            .unwrap()
    );
    // Both sessions attribute to the repo — the second only via project
    // hash — so no "(unattributed)" bucket appears.
    let repo_usage = metrics["usage"]["per_repo"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["repo"] == "metrics-repo")
        .unwrap();
    assert_eq!(repo_usage["all_time"]["input_tokens"], 1_100);
    assert!(
        !metrics["usage"]["per_repo"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["repo"] == "(unattributed)"),
        "project-hash fallback should attribute the uncorrelated session",
    );
    let model_usage = metrics["usage"]["by_model"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["model"] == "claude-opus-5")
        .unwrap();
    assert_eq!(model_usage["usage"]["cached_input_tokens"], 98_000);
    assert_eq!(model_usage["price"]["output_usd_per_million"], 25.0);

    // Control-plane metrics still see the probe commit after the repository
    // path becomes unavailable because they read node-materialized state.
    let git_repo = metrics["git"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["repo"] == "metrics-repo")
        .expect("repo_runtime_state entry should be materialized");
    assert_eq!(git_repo["commits_24h"], 1);
    assert_eq!(git_repo["human_commits_7d"], 1);

    // Flow: first phase auto-starts in_progress (weight 3 = size l).
    assert_eq!(metrics["flow"]["wip"], 1);
    let burndown = metrics["flow"]["burndowns"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["plan_id"] == plan.id.to_string())
        .unwrap();
    assert_eq!(burndown["total_weight"], 4);
    let last_day = burndown["days"].as_array().unwrap().last().unwrap();
    assert_eq!(last_day["remaining_weight"], 4);
    let cfd_last = metrics["flow"]["cfd"].as_array().unwrap().last().unwrap();
    assert_eq!(cfd_last["in_progress"], 3);
    assert_eq!(cfd_last["pending"], 1);
}

#[tokio::test]
/// The node owns the repos directory and answers a name it cannot find with
/// not-found. This has been the shipped behaviour all along — standalone has
/// always routed session creation through its in-process node — the previous
/// 400 came from the local path no deployment used.
async fn create_session_with_missing_repo_returns_404() {
    let h = Harness::new().await;
    let resp = h
        .client
        .post(format!("{}/api/sessions", h.base))
        .json(&json!({ "repo": "no-such-repo" }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 404);
}

#[tokio::test]
async fn admin_retrieval_reindex_proxies_to_retrieval_service() {
    let h = Harness::new().await;
    let seen = Arc::new(Mutex::new(Vec::<(Option<String>, serde_json::Value)>::new()));
    let mock_url = start_retrieval_admin_mock(seen.clone()).await;
    let old_url = std::env::var_os("SULION_RETRIEVAL_URL");
    let old_token = std::env::var_os("SULION_RETRIEVAL_TOKEN");
    std::env::set_var("SULION_RETRIEVAL_URL", mock_url);
    std::env::set_var("SULION_RETRIEVAL_TOKEN", "admin-token");

    let resp = h
        .client
        .post(format!("{}/api/admin/retrieval/reindex", h.base))
        .json(&json!({ "repo": " sulion " }))
        .send()
        .await
        .unwrap();

    restore_env("SULION_RETRIEVAL_URL", old_url);
    restore_env("SULION_RETRIEVAL_TOKEN", old_token);
    assert_eq!(resp.status(), 200);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["generation"], 4);
    assert_eq!(body["backfills_started"], 3);
    assert_eq!(body["sources_seen"], 12);
    assert_eq!(body["sources_marked_pending"], 12);
    assert_eq!(body["sources_deleted"], 1);
    assert_eq!(body["pending_sources"], 12);
    assert_eq!(body["embedding_model"], "test-embed");

    let seen = seen.lock().await;
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].0.as_deref(), Some("Bearer admin-token"));
    assert_eq!(seen[0].1["repo"], "sulion");
    assert!(seen[0].1.get("limit").is_none());
}

async fn start_retrieval_admin_mock(seen: RetrievalAdminMockSeen) -> String {
    async fn handler(
        axum::extract::State(seen): axum::extract::State<RetrievalAdminMockSeen>,
        headers: HeaderMap,
        axum::Json(body): axum::Json<serde_json::Value>,
    ) -> axum::Json<serde_json::Value> {
        let auth = headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);
        let mut seen = seen.lock().await;
        seen.push((auth, body));
        axum::Json(json!({
            "generation": 4,
            "backfills_started": 3,
            "sources_seen": 12,
            "sources_marked_pending": 12,
            "sources_deleted": 1,
            "pending_sources": 12,
            "vector": {
                "extension_installed": true,
                "column_exists": true,
                "ann_index_exists": true
            },
            "embedding_model": "test-embed",
            "embedding_dimensions": 1024
        }))
    }

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = axum::Router::new()
        .route("/v1/reindex", axum::routing::post(handler))
        .with_state(seen);
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    format!("http://{addr}")
}

fn restore_env(key: &str, value: Option<std::ffi::OsString>) {
    if let Some(value) = value {
        std::env::set_var(key, value);
    } else {
        std::env::remove_var(key);
    }
}

#[tokio::test]
async fn history_returns_events_after_ingest_and_correlate() {
    let h = Harness::new().await;

    // Create PTY via the API so we have a real pty row.
    std::fs::create_dir_all(h.repos_root().join("r")).unwrap();
    let created = h.create_session(json!({ "repo": "r" })).await;
    let pty_id = created["id"].as_str().unwrap().parse::<Uuid>().unwrap();

    // Fake a correlation (like the SessionStart hook would).
    let claude_uuid = Uuid::new_v4();
    sulion::correlate::apply(
        &h.state.pool,
        &sulion::correlate::CorrelateMsg {
            pty_id,
            session_uuid: claude_uuid,
            agent: "claude-code".to_string(),
        },
    )
    .await
    .unwrap();

    // Insert events directly (bypassing the JSONL ingester — the REST
    // handler doesn't care where the rows came from).
    let events = [
        (
            0_i64,
            "user",
            json!({"msg": "hello"}),
            Some("user"),
            Some("text"),
            Some("evt-user-1"),
            None::<&str>,
            None::<&str>,
            false,
            false,
            None::<&str>,
        ),
        (
            120_i64,
            "assistant",
            json!({"msg": "hi!"}),
            Some("assistant"),
            Some("text"),
            Some("evt-assistant-1"),
            None::<&str>,
            None::<&str>,
            false,
            false,
            None::<&str>,
        ),
        (
            240_i64,
            "tool_use",
            json!({"name": "functions.exec_command"}),
            Some("assistant"),
            Some("tool_use"),
            Some("evt-tool-1"),
            Some("evt-assistant-1"),
            None::<&str>,
            false,
            false,
            None::<&str>,
        ),
    ];
    for (
        offset,
        kind,
        payload,
        speaker,
        content_kind,
        event_uuid,
        parent_event_uuid,
        related_tool_use_id,
        is_sidechain,
        is_meta,
        subtype,
    ) in &events
    {
        sqlx::query(
            "INSERT INTO events \
             (session_uuid, byte_offset, timestamp, kind, payload, agent, speaker, content_kind, \
              event_uuid, parent_event_uuid, related_tool_use_id, is_sidechain, is_meta, subtype, search_text) \
             VALUES ($1, $2, NOW(), $3, $4, 'claude-code', $5, $6, $7, $8, $9, $10, $11, $12, '')",
        )
        .bind(claude_uuid)
        .bind(offset)
        .bind(kind)
        .bind(payload)
        .bind(speaker)
        .bind(content_kind)
        .bind(event_uuid)
        .bind(parent_event_uuid)
        .bind(related_tool_use_id)
        .bind(is_sidechain)
        .bind(is_meta)
        .bind(subtype)
        .execute(&h.state.pool)
        .await
        .unwrap();
    }
    sqlx::query(
        "INSERT INTO event_blocks \
         (session_uuid, byte_offset, ord, kind, text, tool_id, tool_name, tool_name_canonical, tool_input, is_error, raw) \
         VALUES \
         ($1, 0, 0, 'text', 'hello', NULL, NULL, NULL, NULL, NULL, NULL), \
         ($1, 120, 0, 'text', 'hi!', NULL, NULL, NULL, NULL, NULL, NULL), \
         ($1, 240, 0, 'tool_use', NULL, 'toolu_1', 'functions.exec_command', 'functions.exec_command', '{\"cmd\":\"ls -la\"}'::jsonb, NULL, '{\"debug\":true}'::jsonb)",
    )
    .bind(claude_uuid)
    .execute(&h.state.pool)
    .await
    .unwrap();

    // GET history — no filter
    let body: serde_json::Value = h
        .client
        .get(format!("{}/api/sessions/{}/history", h.base, pty_id))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(body["session_uuid"], claude_uuid.to_string());
    assert_eq!(body["session_agent"], "claude-code");
    assert_eq!(body["events"].as_array().unwrap().len(), 3);
    let first = body["events"][0].as_object().unwrap();
    assert!(
        !first.contains_key("payload"),
        "history response must not expose raw events.payload"
    );
    assert_eq!(body["events"][0]["speaker"], "user");
    assert_eq!(body["events"][0]["content_kind"], "text");
    assert_eq!(body["events"][0]["event_uuid"], "evt-user-1");
    assert_eq!(body["events"][0]["blocks"][0]["kind"], "text");
    assert_eq!(body["events"][0]["blocks"][0]["text"], "hello");
    assert_eq!(body["events"][2]["parent_event_uuid"], "evt-assistant-1");
    assert_eq!(
        body["events"][2]["blocks"][0]["tool_name_canonical"],
        "functions.exec_command"
    );
    assert_eq!(
        body["events"][2]["blocks"][0]["operation_type"],
        "exec_command"
    );
    assert_eq!(
        body["events"][2]["blocks"][0]["operation_category"],
        "utility"
    );
    assert_eq!(
        body["events"][2]["blocks"][0]["tool_input"]["cmd"],
        "ls -la"
    );
    assert!(
        body["events"][2]["blocks"][0].get("raw").is_none(),
        "history response must not expose raw event_blocks.raw"
    );

    // Filter by kind
    let body: serde_json::Value = h
        .client
        .get(format!(
            "{}/api/sessions/{}/history?kind=assistant",
            h.base, pty_id
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(body["events"].as_array().unwrap().len(), 1);
    assert_eq!(body["events"][0]["kind"], "assistant");

    // Pagination: after=120 should return only the event at 240
    let body: serde_json::Value = h
        .client
        .get(format!(
            "{}/api/sessions/{}/history?after=120",
            h.base, pty_id
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let ev = body["events"].as_array().unwrap();
    assert_eq!(ev.len(), 1);
    assert_eq!(ev[0]["byte_offset"], 240);

    h.shutdown_sessions().await;
}

#[tokio::test]
async fn history_with_no_current_session_returns_empty() {
    let h = Harness::new().await;
    std::fs::create_dir_all(h.repos_root().join("r")).unwrap();
    let created = h.create_session(json!({ "repo": "r" })).await;
    let pty_id = created["id"].as_str().unwrap();

    let body: serde_json::Value = h
        .client
        .get(format!("{}/api/sessions/{}/history", h.base, pty_id))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(body["events"].as_array().unwrap().len(), 0);
    assert!(body["session_uuid"].is_null());
    assert!(body["session_agent"].is_null());

    h.shutdown_sessions().await;
}

#[tokio::test]
async fn history_on_unknown_session_returns_404() {
    let h = Harness::new().await;
    let resp = h
        .client
        .get(format!(
            "{}/api/sessions/{}/history",
            h.base,
            Uuid::new_v4()
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 404);
}

#[tokio::test]
async fn timeline_returns_projected_turns() {
    let h = Harness::new().await;

    std::fs::create_dir_all(h.repos_root().join("r")).unwrap();
    let pty_id = insert_test_pty(&h.state.pool, "r", &h.repos_root().join("r")).await;

    let session_uuid = Uuid::new_v4();
    sulion::correlate::apply(
        &h.state.pool,
        &sulion::correlate::CorrelateMsg {
            pty_id,
            session_uuid,
            agent: "claude-code".to_string(),
        },
    )
    .await
    .unwrap();

    for (offset, kind, speaker, content_kind, event_uuid, parent_event_uuid) in [
        (
            0_i64,
            "user",
            Some("user"),
            Some("text"),
            Some("evt-user"),
            None::<&str>,
        ),
        (
            120_i64,
            "assistant",
            Some("assistant"),
            Some("mixed"),
            Some("evt-assistant"),
            None::<&str>,
        ),
        (
            240_i64,
            "user",
            Some("user"),
            Some("tool_result"),
            Some("evt-result"),
            Some("evt-assistant"),
        ),
    ] {
        sqlx::query(
            "INSERT INTO events \
             (session_uuid, byte_offset, timestamp, kind, payload, agent, speaker, content_kind, \
              event_uuid, parent_event_uuid, related_tool_use_id, is_sidechain, is_meta, subtype, search_text) \
             VALUES ($1, $2, NOW(), $3, '{}'::jsonb, 'claude-code', $4, $5, $6, $7, NULL, false, false, NULL, '')",
        )
        .bind(session_uuid)
        .bind(offset)
        .bind(kind)
        .bind(speaker)
        .bind(content_kind)
        .bind(event_uuid)
        .bind(parent_event_uuid)
        .execute(&h.state.pool)
        .await
        .unwrap();
    }

    sqlx::query(
        "INSERT INTO event_blocks \
         (session_uuid, byte_offset, ord, kind, text, tool_id, tool_name, tool_name_canonical, tool_input, tool_output, is_error, raw) \
         VALUES \
         ($1, 0, 0, 'text', 'hello', NULL, NULL, NULL, NULL, NULL, NULL, NULL), \
         ($1, 120, 0, 'text', 'running command', NULL, NULL, NULL, NULL, NULL, NULL, NULL), \
         ($1, 120, 1, 'tool_use', NULL, 'toolu_1', 'Read', 'read', '{\"path\":\"src/lib.rs\"}'::jsonb, NULL, NULL, NULL), \
         ($1, 240, 0, 'tool_result', 'fn main() {}', 'toolu_1', NULL, NULL, NULL, '{\"path\":\"src/lib.rs\",\"old_text\":\"fn old() {}\",\"new_text\":\"fn main() {}\"}'::jsonb, false, NULL)",
    )
    .bind(session_uuid)
    .execute(&h.state.pool)
    .await
    .unwrap();
    sulion::ingest::rebuild_session_projection(&h.state.pool, session_uuid)
        .await
        .unwrap();
    h.state
        .repo_state
        .upsert_repo("r", &h.repos_root().join("r"))
        .await
        .unwrap();

    let response = h
        .client
        .get(format!("{}/api/sessions/{}/timeline", h.base, pty_id))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let body: serde_json::Value = response.json().await.unwrap();

    assert_eq!(body["session_uuid"], session_uuid.to_string());
    assert_eq!(body["session_agent"], "claude-code");
    assert_eq!(body["total_event_count"], 3);
    assert_eq!(body["turns"].as_array().unwrap().len(), 1);
    assert_eq!(body["turns"][0]["preview"], "hello");
    assert_eq!(body["turns"][0]["session_uuid"], session_uuid.to_string());
    assert_eq!(body["turns"][0]["pty_session_id"], pty_id.to_string());
    assert_eq!(body["turns"][0]["operation_count"], 1);
    assert_eq!(body["turns"][0]["operation_badges"][0]["name"], "read");
    assert_eq!(body["turns"][0]["operation_badges"][0]["count"], 1);

    let detail_response = h
        .client
        .get(format!(
            "{}/api/sessions/{}/timeline/turns/0",
            h.base, pty_id
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(detail_response.status(), reqwest::StatusCode::OK);
    let detail: serde_json::Value = detail_response.json().await.unwrap();
    let turn = &detail["turn"];
    assert_eq!(turn["tool_pairs"][0]["name"], "read");
    assert_eq!(turn["tool_pairs"][0]["category"], "inspect");
    assert_eq!(
        turn["tool_pairs"][0]["result"]["payload"]["old_text"],
        "fn old() {}"
    );
    assert_eq!(
        turn["tool_pairs"][0]["result"]["payload"]["new_text"],
        "fn main() {}"
    );
    assert_eq!(
        turn["tool_pairs"][0]["file_touches"][0]["path"],
        "src/lib.rs"
    );
    assert_eq!(turn["items"].as_array().unwrap().len(), 1);
    assert_eq!(turn["items"][0]["offset"], 120);
    assert_eq!(turn["items"][0]["kind"], "assistant");
    assert_eq!(detail["through"], 240);
    assert!(turn["markdown"]
        .as_str()
        .unwrap()
        .contains("**Tool:** `read` `src/lib.rs`"));

    // Nothing changed since that read: the delta is empty but the header
    // stays current.
    let through = detail["through"].as_i64().unwrap();
    let delta: serde_json::Value = h
        .client
        .get(format!(
            "{}/api/sessions/{}/timeline/turns/0?since={through}",
            h.base, pty_id
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(delta["since"], through);
    assert_eq!(delta["turn"]["items"], json!([]));
    assert_eq!(delta["turn"]["tool_pairs"], json!([]));
    assert_eq!(delta["turn"]["event_count"], 3);

    // The session route serves a transcript by reference.
    let referenced: serde_json::Value = h
        .client
        .get(format!(
            "{}/api/timeline/sessions/{}/turns?ids=0",
            h.base, session_uuid
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(referenced["turns"].as_array().unwrap().len(), 1);
    assert_eq!(referenced["turns"][0]["preview"], "hello");
}

/// Uploads are capped by the handler at 50 MiB, not by the framework's
/// default request body limit.
#[tokio::test]
async fn repo_upload_accepts_files_past_the_default_body_limit() {
    let h = Harness::new().await;
    std::fs::create_dir_all(h.repos_root().join("r")).unwrap();
    let payload = vec![b'x'; 3 * 1024 * 1024];
    let boundary = "sulion-upload-boundary";
    let mut body = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"big.bin\"\r\n\
         Content-Type: application/octet-stream\r\n\r\n"
    )
    .into_bytes();
    body.extend_from_slice(&payload);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

    let response = h
        .client
        .post(format!("{}/api/repos/r/upload?path=uploads", h.base))
        .header(
            reqwest::header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(body)
        .send()
        .await
        .unwrap();
    let status = response.status();
    assert_eq!(
        status,
        reqwest::StatusCode::OK,
        "{}",
        response.text().await.unwrap()
    );
    assert_eq!(
        std::fs::read(h.repos_root().join("r/uploads/big.bin")).unwrap(),
        payload
    );
}

#[tokio::test]
async fn multipart_node_upload_does_not_follow_symlinks() {
    let h = Harness::new().await;
    let root = h.repos_root().join("r");
    std::fs::create_dir_all(&root).unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(outside.path(), root.join("escape")).unwrap();
    std::os::unix::fs::symlink(outside.path().join("absent"), root.join("file")).unwrap();
    for (directory, success) in [("escape/new", false), ("", true)] {
        let response = h.client.post(format!("{}/api/repos/r/upload?path={directory}", h.base))
            .header("content-type", "multipart/form-data; boundary=fixture")
            .body("--fixture\r\nContent-Disposition: form-data; name=\"file\"; filename=\"file\"\r\n\r\nnew bytes\r\n--fixture--\r\n")
            .send().await.unwrap();
        assert_eq!(
            response.status().is_success(),
            success,
            "{}",
            response.text().await.unwrap()
        );
    }
    assert!(!outside.path().join("new").exists());
    assert!(!outside.path().join("absent").exists());
    assert_eq!(std::fs::read(root.join("file")).unwrap(), b"new bytes");
}

#[tokio::test]
async fn repo_timeline_returns_merged_turns_across_sessions() {
    let h = Harness::new().await;

    std::fs::create_dir_all(h.repos_root().join("r")).unwrap();

    let first_created = h.create_session(json!({ "repo": "r" })).await;
    let first_pty_id = first_created["id"]
        .as_str()
        .unwrap()
        .parse::<Uuid>()
        .unwrap();

    let second_created = h.create_session(json!({ "repo": "r" })).await;
    let second_pty_id = second_created["id"]
        .as_str()
        .unwrap()
        .parse::<Uuid>()
        .unwrap();

    let first_session_uuid = Uuid::new_v4();
    sulion::correlate::apply(
        &h.state.pool,
        &sulion::correlate::CorrelateMsg {
            pty_id: first_pty_id,
            session_uuid: first_session_uuid,
            agent: "codex".to_string(),
        },
    )
    .await
    .unwrap();
    sqlx::query("UPDATE pty_sessions SET label = 'one' WHERE id = $1")
        .bind(first_pty_id)
        .execute(&h.state.pool)
        .await
        .unwrap();

    let second_session_uuid = Uuid::new_v4();
    sulion::correlate::apply(
        &h.state.pool,
        &sulion::correlate::CorrelateMsg {
            pty_id: second_pty_id,
            session_uuid: second_session_uuid,
            agent: "claude-code".to_string(),
        },
    )
    .await
    .unwrap();
    sqlx::query("UPDATE pty_sessions SET label = 'two' WHERE id = $1")
        .bind(second_pty_id)
        .execute(&h.state.pool)
        .await
        .unwrap();

    let ts_one = DateTime::parse_from_rfc3339("2026-04-20T00:00:00Z")
        .unwrap()
        .with_timezone(&Utc);
    let ts_two = DateTime::parse_from_rfc3339("2026-04-20T01:00:00Z")
        .unwrap()
        .with_timezone(&Utc);

    for (session_uuid, ts, prompt) in [
        (first_session_uuid, ts_one, "first prompt"),
        (second_session_uuid, ts_two, "second prompt"),
    ] {
        sqlx::query(
            "INSERT INTO events \
             (session_uuid, byte_offset, timestamp, kind, payload, agent, speaker, content_kind, \
              event_uuid, parent_event_uuid, related_tool_use_id, is_sidechain, is_meta, subtype, search_text) \
             VALUES ($1, 0, $2, 'user', '{}'::jsonb, 'codex', 'user', 'text', NULL, NULL, NULL, false, false, NULL, '')",
        )
        .bind(session_uuid)
        .bind(ts)
        .execute(&h.state.pool)
        .await
        .unwrap();

        sqlx::query(
            "INSERT INTO event_blocks \
             (session_uuid, byte_offset, ord, kind, text, tool_id, tool_name, tool_name_canonical, tool_input, is_error, raw) \
             VALUES ($1, 0, 0, 'text', $2, NULL, NULL, NULL, NULL, NULL, NULL)",
        )
        .bind(session_uuid)
        .bind(prompt)
        .execute(&h.state.pool)
        .await
        .unwrap();

        sulion::ingest::rebuild_session_projection(&h.state.pool, session_uuid)
            .await
            .unwrap();
    }

    let body: serde_json::Value = h
        .client
        .get(format!("{}/api/repos/r/timeline", h.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    assert!(body["session_uuid"].is_null());
    assert!(body["session_agent"].is_null());
    assert_eq!(body["turns"].as_array().unwrap().len(), 2);
    assert_eq!(body["turns"][0]["preview"], "first prompt");
    assert_eq!(body["turns"][0]["session_label"], "one");
    assert_eq!(body["turns"][0]["pty_session_id"], first_pty_id.to_string());
    assert_eq!(body["turns"][1]["preview"], "second prompt");
    assert_eq!(body["turns"][1]["session_label"], "two");
    assert_eq!(
        body["turns"][1]["pty_session_id"],
        second_pty_id.to_string()
    );

    h.shutdown_sessions().await;
}

async fn seed_file_read(h: &Harness, pty_id: Uuid, session_uuid: Uuid) {
    sulion::correlate::apply(
        &h.state.pool,
        &sulion::correlate::CorrelateMsg {
            pty_id,
            session_uuid,
            agent: "codex".to_string(),
        },
    )
    .await
    .unwrap();

    for (offset, kind, speaker, content_kind) in [
        (0_i64, "user", Some("user"), Some("text")),
        (120_i64, "assistant", Some("assistant"), Some("mixed")),
        (240_i64, "user", Some("user"), Some("tool_result")),
    ] {
        sqlx::query(
            "INSERT INTO events \
             (session_uuid, byte_offset, timestamp, kind, payload, agent, speaker, content_kind, \
              event_uuid, parent_event_uuid, related_tool_use_id, is_sidechain, is_meta, subtype, search_text) \
             VALUES ($1, $2, NOW(), $3, '{}'::jsonb, 'codex', $4, $5, NULL, NULL, NULL, false, false, NULL, '')",
        )
        .bind(session_uuid)
        .bind(offset)
        .bind(kind)
        .bind(speaker)
        .bind(content_kind)
        .execute(&h.state.pool)
        .await
        .unwrap();
    }

    sqlx::query(
        "INSERT INTO event_blocks \
         (session_uuid, byte_offset, ord, kind, text, tool_id, tool_name, tool_name_canonical, tool_input, is_error, raw) \
         VALUES \
         ($1, 0, 0, 'text', 'inspect file', NULL, NULL, NULL, NULL, NULL, NULL), \
         ($1, 120, 0, 'tool_use', NULL, 'toolu_1', 'read_file', 'read', '{\"path\":\"src/lib.rs\"}'::jsonb, NULL, NULL), \
         ($1, 240, 0, 'tool_result', 'fn main() {}', 'toolu_1', NULL, NULL, NULL, false, NULL)",
    )
    .bind(session_uuid)
    .execute(&h.state.pool)
    .await
    .unwrap();

    sulion::ingest::rebuild_session_projection(&h.state.pool, session_uuid)
        .await
        .unwrap();
}

#[tokio::test]
async fn ui_history_and_file_trace_only_show_personal_sessions() {
    let h = Harness::new().await;

    std::fs::create_dir_all(h.repos_root().join("r/src")).unwrap();
    std::fs::write(h.repos_root().join("r/src/lib.rs"), "fn main() {}\n").unwrap();
    let pty_id = insert_test_pty(&h.state.pool, "r", &h.repos_root().join("r")).await;

    let session_uuid = Uuid::new_v4();
    let bot_pty = Uuid::new_v4();
    let bot = Uuid::new_v4();
    sqlx::query("INSERT INTO session_owners(id, tenant_id) VALUES ($1, 'sulion')")
        .bind(bot_pty)
        .execute(&h.state.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO pty_sessions (id, repo, working_dir, state) VALUES ($1, 'r', $2, 'live')",
    )
    .bind(bot_pty)
    .bind(h.repos_root().join("r").to_string_lossy().as_ref())
    .execute(&h.state.pool)
    .await
    .unwrap();
    seed_file_read(&h, pty_id, session_uuid).await;
    seed_file_read(&h, bot_pty, bot).await;
    // A bad child link must not add the other tenant's turn to the parent.
    sqlx::query("INSERT INTO timeline_child_links(session_uuid,pair_id,child_session_uuid) VALUES ($1,'toolu_1',$2)")
        .bind(session_uuid).bind(bot).execute(&h.state.pool).await.unwrap();
    h.state
        .repo_state
        .upsert_repo("r", &h.repos_root().join("r"))
        .await
        .unwrap();
    // upsert_repo only records runtime state; the route resolves the owning
    // node from the `repos` row, which a node writes when it claims what it
    // discovered.

    let response = h
        .client
        .get(format!(
            "{}/api/repos/r/file-trace?path=src%2Flib.rs",
            h.base
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let body: serde_json::Value = response.json().await.unwrap();

    assert_eq!(body["path"], "src/lib.rs");
    assert_eq!(body["touches"].as_array().unwrap().len(), 1);
    assert_eq!(body["touches"][0]["pty_session_id"], pty_id.to_string());
    assert_eq!(body["touches"][0]["turn_id"], 0);
    assert_eq!(body["touches"][0]["touch_kind"], "inspect");
    check_personal_history(&h, pty_id, session_uuid, bot_pty, bot).await;
}

async fn check_personal_history(h: &Harness, me: Uuid, personal: Uuid, bot_pty: Uuid, bot: Uuid) {
    let timeline: serde_json::Value = h
        .client
        .get(format!(
            "{}/api/repos/r/timeline?show_sidechain=true",
            h.base
        ))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(timeline["turns"].as_array().unwrap().len(), 1);
    assert_eq!(timeline["turns"][0]["session_uuid"], personal.to_string());
    let monitor: serde_json::Value = h
        .client
        .post(format!("{}/api/monitor/timeline", h.base))
        .json(&json!({"session_ids":[me,bot_pty]}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(monitor["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(monitor["sessions"][0]["pty_session_id"], me.to_string());
    assert!(!monitor.to_string().contains(&bot.to_string()));
    let servers = format!("{}/api/monitor/dev-servers", h.base);
    for action in ["logs", "stop", "unregister", "restart"] {
        let response = h
            .client
            .post(&servers)
            .json(&json!({"action": action, "pty": bot_pty, "id": "hidden"}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::NOT_FOUND);
    }
    // Commands and ports may only originate in a toolset.
    let registration = h
        .client
        .post(&servers)
        .json(&json!({"action": "register", "pty": me, "port": 3000}))
        .send()
        .await
        .unwrap();
    assert_eq!(
        registration.status(),
        reqwest::StatusCode::UNPROCESSABLE_ENTITY
    );
    for path in [
        format!("sessions/{bot_pty}/history"),
        format!("sessions/{me}/history?session={bot}"),
        format!("sessions/{me}/timeline?claude_session={bot}"),
        format!("sessions/{bot_pty}/timeline/turns/0"),
        format!("sessions/{bot_pty}/future-prompts"),
        format!("sessions/{bot_pty}/submitted-prompts"),
        format!("sessions/{bot_pty}/model-switches"),
        format!("repos/r/timeline/turns/{bot}/0"),
        format!("timeline/sessions/{bot}/turns"),
        format!("timeline/{bot}/turns/0/stream"),
        format!("timeline/{bot}/turns/0/operations?ids=%5B%22toolu_1%22%5D"),
        format!("timeline/{bot}/turns/0/digest"),
        format!("timeline/{bot}/summaries"),
    ] {
        let response = h
            .client
            .get(format!("{}/api/{path}", h.base))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::NOT_FOUND, "{path}");
    }
    for (path, payload) in [
        ("ws-tickets", json!({"session_id":bot_pty})),
        (
            "sessions",
            json!({"repo":"r","resume_session_uuid":bot,"resume_agent":"codex"}),
        ),
    ] {
        let response = h
            .client
            .post(format!("{}/api/{path}", h.base))
            .json(&payload)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::NOT_FOUND, "{path}");
    }
    // A stale attachment must not bring bot metadata into the personal sidebar.
    sqlx::query("UPDATE pty_sessions SET current_session_uuid = $1 WHERE id = $2")
        .bind(bot)
        .bind(me)
        .execute(&h.state.pool)
        .await
        .unwrap();
    let state: serde_json::Value = h
        .client
        .get(format!("{}/api/app-state", h.base))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let sessions = state["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0]["id"], me.to_string());
    assert!(sessions[0]["current_session_uuid"].is_null());
    assert_eq!(sessions[0]["timeline_revision"], 0);
}

#[tokio::test]
async fn repo_file_preview_defers_binary_media_and_raw_route_streams_bytes() {
    let h = Harness::new().await;
    std::fs::create_dir_all(h.repos_root().join("r/assets")).unwrap();
    std::fs::write(h.repos_root().join("r/readme.md"), "# hi\n").unwrap();
    let png: [u8; 12] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 1, 2, 3];
    std::fs::write(h.repos_root().join("r/assets/logo.png"), png).unwrap();

    // Text preview inlines content with its real MIME.
    let md: serde_json::Value = h
        .client
        .get(format!("{}/api/repos/r/file?path=readme.md", h.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(md["mime"], "text/markdown");
    assert_eq!(md["binary"], false);
    assert_eq!(md["content"], "# hi\n");

    // A PNG preview reports image/png with no inline content — bytes are
    // fetched from the raw route, not nulled to octet-stream as before.
    let meta: serde_json::Value = h
        .client
        .get(format!(
            "{}/api/repos/r/file?path=assets%2Flogo.png",
            h.base
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(meta["mime"], "image/png");
    assert_eq!(meta["binary"], true);
    assert!(meta["content"].is_null());

    // The raw route streams the actual bytes with the correct content type.
    let raw = h
        .client
        .get(format!(
            "{}/api/repos/r/file/raw?path=assets%2Flogo.png",
            h.base
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(raw.status(), reqwest::StatusCode::OK);
    assert_eq!(raw.headers()[reqwest::header::CONTENT_TYPE], "image/png");
    assert_eq!(raw.headers()[reqwest::header::ACCEPT_RANGES], "bytes");
    assert_eq!(raw.bytes().await.unwrap().as_ref(), png.as_slice());

    // A Range request yields 206 with just the requested slice.
    let part = h
        .client
        .get(format!(
            "{}/api/repos/r/file/raw?path=assets%2Flogo.png",
            h.base
        ))
        .header(reqwest::header::RANGE, "bytes=0-3")
        .send()
        .await
        .unwrap();
    assert_eq!(part.status(), reqwest::StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        part.headers()[reqwest::header::CONTENT_RANGE],
        format!("bytes 0-3/{}", png.len())
    );
    assert_eq!(part.bytes().await.unwrap().as_ref(), &png[0..4]);

    h.shutdown_sessions().await;
}

#[tokio::test]
async fn app_state_repos_reflect_materialized_directory_scan() {
    let h = Harness::new().await;
    std::fs::create_dir_all(h.repos_root().join("aaa")).unwrap();
    std::fs::create_dir_all(h.repos_root().join("bbb")).unwrap();
    std::fs::create_dir_all(h.repos_root().join(".hidden")).unwrap();
    h.state.repo_state.sync_repos_once().await.unwrap();

    let body: serde_json::Value = h
        .client
        .get(format!("{}/api/app-state", h.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let names: Vec<&str> = body["repos"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["aaa", "bbb"]);
}

#[tokio::test]
async fn create_repo_init_creates_git_dir() {
    let h = Harness::new().await;
    let resp = h
        .client
        .post(format!("{}/api/repos", h.base))
        .json(&json!({ "name": "freshy" }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 201);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["name"], "freshy");
    assert!(h.repos_root().join("freshy/.git").exists());
}

#[tokio::test]
async fn create_repo_rejects_duplicate_and_invalid_names() {
    let h = Harness::new().await;
    // pre-existing
    std::fs::create_dir_all(h.repos_root().join("x")).unwrap();
    let resp = h
        .client
        .post(format!("{}/api/repos", h.base))
        .json(&json!({ "name": "x" }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 400);

    // invalid name — contains slash
    let resp = h
        .client
        .post(format!("{}/api/repos", h.base))
        .json(&json!({ "name": "bad/name" }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 400);
}

#[tokio::test]
async fn rename_repo_moves_checkout_and_updates_session_records() {
    let h = Harness::new().await;
    let old_path = h.repos_root().join("oldrepo");
    std::fs::create_dir_all(old_path.join("src")).unwrap();
    h.state
        .repo_state
        .upsert_repo("oldrepo", &old_path)
        .await
        .unwrap();
    h.runtime
        .workspace_state()
        .ensure_main_workspace("oldrepo", &old_path)
        .await
        .unwrap();
    let pty_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO pty_sessions (id, repo, working_dir, state, created_at) \
         VALUES ($1, 'oldrepo', $2, 'dead', NOW())",
    )
    .bind(pty_id)
    .bind(old_path.join("src").to_string_lossy().as_ref())
    .execute(&h.state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO code_roots (root_kind, name, path, repo_name) \
         VALUES ('repo', 'oldrepo', $1, 'oldrepo'), \
                ('repo', 'oldrepo', $2, 'oldrepo'), \
                ('repo', 'newrepo', $3, 'newrepo')",
    )
    .bind(old_path.to_string_lossy().as_ref())
    .bind("/home/dev/repos/oldrepo")
    .bind(h.repos_root().join("newrepo").to_string_lossy().as_ref())
    .execute(&h.state.pool)
    .await
    .unwrap();

    let gate = h.runtime.repo_lifecycle_gate_for_tests();
    let deployment_id = Uuid::new_v4();
    sqlx::query("INSERT INTO dora_deployments(id, repo_name, source_key, revision, deployed_at, source_url) \
        VALUES ($1, 'oldrepo', 'rename-fixture', 'abcd', NOW(), 'https://github.com/acme/app/actions/runs/1')")
        .bind(deployment_id).execute(&h.state.pool).await.unwrap();
    sqlx::query("INSERT INTO dora_commit_deployments(repo_name, revision, deployment_id, committed_at, baseline) \
        VALUES ('oldrepo', 'abcd', $1, NOW(), TRUE)")
        .bind(deployment_id).execute(&h.state.pool).await.unwrap();
    sqlx::query("INSERT INTO dora_run_checks(repo_name, source_key, production_source) VALUES ('oldrepo', 'rename-fixture', TRUE)")
        .execute(&h.state.pool).await.unwrap();
    let workspace_id = Uuid::new_v4();
    sulion::plans::diagrams::register(
        &h.state.pool,
        "oldrepo",
        workspace_id,
        &"a".repeat(48),
        "System diagram",
    )
    .await
    .unwrap();
    let mutation_guard = gate.hold_write_for_test().await;
    let workspace_state = h.runtime.workspace_state();
    let mut discovery =
        tokio::spawn(async move { workspace_state.sync_main_workspaces_once().await });
    assert!(
        tokio::time::timeout(Duration::from_millis(50), &mut discovery)
            .await
            .is_err(),
        "workspace discovery must wait for repository lifecycle mutations"
    );
    drop(mutation_guard);
    discovery.await.unwrap().unwrap();

    let scan_guard = gate.hold_read_for_test().await;
    let client = h.client.clone();
    let url = format!("{}/api/repos/oldrepo", h.base);
    let mut rename = tokio::spawn(async move {
        client
            .patch(url)
            .json(&json!({ "name": "newrepo" }))
            .send()
            .await
            .unwrap()
    });
    assert!(
        tokio::time::timeout(Duration::from_millis(50), &mut rename)
            .await
            .is_err(),
        "repo rename must wait for repository discovery readers"
    );
    assert!(h.repos_root().join("oldrepo").is_dir());
    assert!(!h.repos_root().join("newrepo").exists());
    drop(scan_guard);

    let resp = rename.await.unwrap();
    assert_eq!(resp.status(), 200);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["name"], "newrepo");
    assert!(sulion::plans::diagrams::list_repo(&h.state.pool, "oldrepo")
        .await
        .unwrap()
        .is_empty());
    let diagrams = sulion::plans::diagrams::list_repo(&h.state.pool, "newrepo")
        .await
        .unwrap();
    assert_eq!(diagrams[0].workspace_id, workspace_id);
    for table in [
        "dora_deployments",
        "dora_commit_deployments",
        "dora_run_checks",
    ] {
        let names: Vec<String> = sqlx::query_scalar(&format!("SELECT repo_name FROM {table}"))
            .fetch_all(&h.state.pool)
            .await
            .unwrap();
        assert_eq!(names, vec!["newrepo"]);
    }
    assert!(!h.repos_root().join("oldrepo").exists());
    assert!(h.repos_root().join("newrepo/src").is_dir());

    let (repo, working_dir): (String, String) =
        sqlx::query_as("SELECT repo, working_dir FROM pty_sessions WHERE id = $1")
            .bind(pty_id)
            .fetch_one(&h.state.pool)
            .await
            .unwrap();
    assert_eq!(repo, "newrepo");
    assert_eq!(
        working_dir,
        h.repos_root()
            .join("newrepo/src")
            .to_string_lossy()
            .into_owned()
    );
    let active_code_roots: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM code_roots \
          WHERE deleted_at IS NULL \
            AND (name IN ('oldrepo', 'newrepo') \
                 OR repo_name IN ('oldrepo', 'newrepo'))",
    )
    .fetch_one(&h.state.pool)
    .await
    .unwrap();
    assert_eq!(active_code_roots, 0);
    let retired_code_roots: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM code_roots \
          WHERE deleted_at IS NOT NULL \
            AND (name IN ('oldrepo', 'newrepo') \
                 OR repo_name IN ('oldrepo', 'newrepo'))",
    )
    .fetch_one(&h.state.pool)
    .await
    .unwrap();
    assert_eq!(retired_code_roots, 3);
}

#[tokio::test]
async fn delete_repo_requires_force_for_dirty_checkout() {
    let h = Harness::new().await;
    let resp = h
        .client
        .post(format!("{}/api/repos", h.base))
        .json(&json!({ "name": "dirtyrepo" }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 201);
    std::fs::write(h.repos_root().join("dirtyrepo/notes.txt"), "dirty\n").unwrap();

    let resp = h
        .client
        .delete(format!("{}/api/repos/dirtyrepo", h.base))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 400);
    assert!(h.repos_root().join("dirtyrepo").is_dir());

    let resp = h
        .client
        .delete(format!("{}/api/repos/dirtyrepo?force=true", h.base))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 204);
    assert!(!h.repos_root().join("dirtyrepo").exists());
}

#[tokio::test]
async fn health_endpoint_reports_ok_when_db_reachable() {
    let h = Harness::new().await;
    let resp = h
        .client
        .get(format!("{}/health", h.base))
        .timeout(Duration::from_secs(3))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["status"], "ok");
    assert_eq!(body["db"], "ok");
    assert_eq!(body["role"], "control-plane");
    // The harness attaches an in-process node over loopback, which is what
    // standalone does, so the node reads as connected rather than absent.
    assert_eq!(body["development_node"], "connected");
}

#[tokio::test]
async fn plan_node_editor_rejects_stale_revision_after_patch() {
    let h = Harness::new().await;
    let initial: serde_json::Value = h
        .client
        .post(format!("{}/api/repos/authoring/plan-nodes", h.base))
        .json(&json!({"title": "Draft", "body": "Initial scope"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let id = initial["id"].as_str().unwrap();
    let revision = initial["revision"].as_i64().unwrap();
    let url = format!("{}/api/plan-nodes/{id}", h.base);

    let patched: serde_json::Value = h
        .client
        .post(format!("{}/api/repos/authoring/plan-patch", h.base))
        .json(&json!({
            "reason": "Refine architecture",
            "operations": [
                {
                    "op": "edit_node",
                    "node_id": id,
                    "body": "Reuse the existing owner",
                    "revision": revision
                },
                {
                    "op": "create_node",
                    "temp_id": "child",
                    "parent_id": id,
                    "title": "Implement",
                    "state": "ready",
                    "size": "m"
                }
            ]
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(patched["applied"], 2);
    let child_id = patched["created_node_ids"]["child"].as_str().unwrap();

    // Stale revision on root fails with 409 Conflict.
    let stale = h
        .client
        .patch(&url)
        .json(&json!({"revision": revision, "body": "Stale form"}))
        .send()
        .await
        .unwrap();
    assert_eq!(stale.status(), reqwest::StatusCode::CONFLICT);

    // Listing repo roots returns summaries with leaf rollups.
    let listed: serde_json::Value = h
        .client
        .get(format!("{}/api/repos/authoring/plan-nodes", h.base))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(listed[0]["id"], id);
    assert_eq!(listed[0]["total_leaves"], 1);
    assert_eq!(listed[0]["ready_leaves"], 1);

    let current: serde_json::Value = h
        .client
        .get(&url)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(current["body"], "Reuse the existing owner");
    assert_eq!(current["children"][0]["id"], child_id);

    // Editing child with its current revision succeeds.
    let child_url = format!("{}/api/plan-nodes/{child_id}", h.base);
    let saved: serde_json::Value = h
        .client
        .patch(&child_url)
        .json(&json!({"revision": 1, "title": "Current task", "state": "in_progress"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(saved["revision"], 2);
    assert_eq!(saved["title"], "Current task");
    assert_eq!(saved["state"], "in_progress");
}

#[tokio::test]
async fn plan_node_lineage_entries_basis_evidence_and_dependencies() {
    let h = Harness::new().await;

    let root: serde_json::Value = h
        .client
        .post(format!("{}/api/repos/lineage/plan-nodes", h.base))
        .json(&json!({"title": "City", "body": "Grow urban fabric"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let root_id = root["id"].as_str().unwrap();

    // Add boundary + blocking question + decision on root.
    let boundary: serde_json::Value = h
        .client
        .post(format!("{}/api/plan-nodes/{root_id}/entries", h.base))
        .json(&json!({
            "kind": "boundary",
            "attribution": "user_requirement",
            "text": "Browser only"
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let boundary_id = boundary["id"].as_str().unwrap();

    let question: serde_json::Value = h
        .client
        .post(format!("{}/api/plan-nodes/{root_id}/entries", h.base))
        .json(&json!({
            "kind": "question",
            "text": "Which scale?",
            "blocking": true
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let question_id = question["id"].as_str().unwrap();

    let decision: serde_json::Value = h
        .client
        .post(format!("{}/api/plan-nodes/{root_id}/entries", h.base))
        .json(&json!({
            "kind": "decision",
            "text": "Use street scale"
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let decision_id = decision["id"].as_str().unwrap();

    // Create child + grandchild.
    let branch: serde_json::Value = h
        .client
        .post(format!("{}/api/repos/lineage/plan-nodes", h.base))
        .json(&json!({"parent_id": root_id, "title": "Prototype"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let branch_id = branch["id"].as_str().unwrap();

    let leaf: serde_json::Value = h
        .client
        .post(format!("{}/api/repos/lineage/plan-nodes", h.base))
        .json(&json!({
            "parent_id": branch_id,
            "title": "Try it",
            "state": "ready",
            "acceptance": "Renders in browser"
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let leaf_id = leaf["id"].as_str().unwrap();
    assert_eq!(leaf["depth"], 2);
    assert_eq!(leaf["ancestors"].as_array().unwrap().len(), 2);
    assert_eq!(leaf["dispatchable"], false);

    // Move cycle rejected (root under leaf -> 400).
    let bad_move = h
        .client
        .post(format!("{}/api/plan-nodes/{root_id}/move", h.base))
        .json(&json!({"parent_id": leaf_id}))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_move.status(), reqwest::StatusCode::BAD_REQUEST);

    // Open questions endpoint lists the blocking question; ready endpoint is empty.
    let questions: serde_json::Value = h
        .client
        .get(format!("{}/api/repos/lineage/plan-nodes/questions", h.base))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(questions.as_array().unwrap().len(), 1);
    assert_eq!(questions[0]["entry"]["id"], question_id);

    let ready_blocked: serde_json::Value = h
        .client
        .get(format!("{}/api/repos/lineage/plan-nodes/ready", h.base))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(ready_blocked, json!([]));

    // Answer the question with the decision -> leaf becomes ready.
    h.client
        .patch(format!("{}/api/plan-entries/{question_id}", h.base))
        .json(&json!({"answer_entry_id": decision_id}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();

    let ready_now: serde_json::Value = h
        .client
        .get(format!("{}/api/repos/lineage/plan-nodes/ready", h.base))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(ready_now.as_array().unwrap().len(), 1);
    assert_eq!(ready_now[0]["id"], leaf_id);

    // Cross-tree dependency + cycle rejection.
    let prereq: serde_json::Value = h
        .client
        .post(format!("{}/api/repos/lineage/plan-nodes", h.base))
        .json(&json!({"title": "Asset pipeline", "state": "ready"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let prereq_id = prereq["id"].as_str().unwrap();

    let dep_added: serde_json::Value = h
        .client
        .post(format!("{}/api/plan-nodes/{leaf_id}/dependencies", h.base))
        .json(&json!({"depends_on_id": prereq_id}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(dep_added["dispatchable"], false);

    let dep_cycle = h
        .client
        .post(format!(
            "{}/api/plan-nodes/{prereq_id}/dependencies",
            h.base
        ))
        .json(&json!({"depends_on_id": leaf_id}))
        .send()
        .await
        .unwrap();
    assert_eq!(dep_cycle.status(), reqwest::StatusCode::BAD_REQUEST);

    h.client
        .delete(format!(
            "{}/api/plan-nodes/{leaf_id}/dependencies/{prereq_id}",
            h.base
        ))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();

    // Basis staleness + evidence + retiring decision reopens question.
    h.client
        .put(format!("{}/api/plan-nodes/{leaf_id}/basis", h.base))
        .json(&json!({"entry_ids": [decision_id, boundary_id]}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();

    let evidence: serde_json::Value = h
        .client
        .post(format!("{}/api/plan-nodes/{leaf_id}/evidence", h.base))
        .json(&json!({
            "observation": "The model builds street-scale features",
            "reference": "src/city.rs"
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(evidence["ancestor_revisions"][root_id].is_number());

    // Retire the decision -> marks basis stale (retired) AND reopens the question!
    h.client
        .post(format!("{}/api/plan-entries/{decision_id}/retire", h.base))
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();

    let leaf_after: serde_json::Value = h
        .client
        .get(format!("{}/api/plan-nodes/{leaf_id}", h.base))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(leaf_after["needs_review"], true);
    assert_eq!(leaf_after["dispatchable"], false);
    assert!(leaf_after["basis"]
        .as_array()
        .unwrap()
        .iter()
        .any(|b| b["entry_id"] == decision_id && b["retired"] == true && b["stale"] == true));

    // Tree and events endpoints.
    let tree: serde_json::Value = h
        .client
        .get(format!(
            "{}/api/repos/lineage/plan-nodes/tree?root_id={root_id}",
            h.base
        ))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(tree.as_array().unwrap().len(), 3);

    let events: Vec<serde_json::Value> = h
        .client
        .get(format!("{}/api/plan-nodes/{root_id}/events", h.base))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(events
        .iter()
        .any(|e| e["event_type"] == "question_reopened"));
}

#[tokio::test]
async fn published_plan_tree_lifecycle_projects_into_app_state() {
    let h = Harness::new().await;
    let repo_name = "planned";
    let repo_path = h.repos_root().join(repo_name);
    std::fs::create_dir_all(&repo_path).unwrap();
    let pty_id = insert_test_pty(&h.state.pool, repo_name, &repo_path).await;
    sqlx::query(
        "UPDATE pty_sessions \
            SET agent_runtime_agent = 'codex', agent_runtime_state = 'running', \
                agent_runtime_started_at = NOW() \
          WHERE id = $1",
    )
    .bind(pty_id)
    .execute(&h.state.pool)
    .await
    .unwrap();
    sulion::activity::set(
        &h.state.pool,
        pty_id,
        sulion::activity::ActivityState::Working,
        Some("Implementing the API"),
        None,
        "agent",
        "explicit",
    )
    .await
    .unwrap();

    let response = h
        .client
        .post(format!("{}/api/repos/{repo_name}/plan-nodes", h.base))
        .json(&json!({
            "title": "Native plans",
            "body": "Publish durable plan tree",
            "state": "in_progress",
            "attach_pty_id": pty_id
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 201);
    let root: serde_json::Value = response.json().await.unwrap();
    let root_id = root["id"].as_str().unwrap();
    assert_eq!(root["attachments"][0]["pty_session_id"], pty_id.to_string());

    let first: serde_json::Value = h
        .client
        .post(format!("{}/api/repos/{repo_name}/plan-nodes", h.base))
        .json(&json!({
            "parent_id": root_id,
            "title": "Backend",
            "body": "Schema and service",
            "state": "in_progress"
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let first_id = first["id"].as_str().unwrap();

    let second: serde_json::Value = h
        .client
        .post(format!("{}/api/repos/{repo_name}/plan-nodes", h.base))
        .json(&json!({
            "parent_id": root_id,
            "title": "Frontend",
            "body": "Plan workspace",
            "state": "ready"
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let second_id = second["id"].as_str().unwrap();

    // Reorder second before first via /move.
    let reordered: serde_json::Value = h
        .client
        .post(format!("{}/api/plan-nodes/{second_id}/move", h.base))
        .json(&json!({"to_start": true}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(reordered["position"], 1);

    // Cross-repo attachment is rejected with 400.
    let other_pty = insert_test_pty(&h.state.pool, "other-repo", &repo_path).await;
    let cross_repo = h
        .client
        .post(format!("{}/api/plan-nodes/{root_id}/attach", h.base))
        .json(&json!({"pty_session_id": other_pty}))
        .send()
        .await
        .unwrap();
    assert_eq!(cross_repo.status(), 400);

    let state: serde_json::Value = h
        .client
        .get(format!("{}/api/app-state", h.base))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let session = state["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|session| session["id"] == pty_id.to_string())
        .unwrap();
    assert_eq!(session["activity"]["state"], "working");
    assert_eq!(session["activity"]["summary"], "Implementing the API");
    assert_eq!(session["current_plan"]["node_id"], root_id);
    assert_eq!(session["current_plan"]["root_id"], root_id);
    assert_eq!(session["current_plan"]["total_leaves"], 2);
    assert_eq!(session["current_plan"]["done_leaves"], 0);
    assert_eq!(state["plans"][0]["title"], "Native plans");

    // Complete leaves and root, and detach PTY.
    for node_id in [first_id, second_id, root_id] {
        let resp = h
            .client
            .patch(format!("{}/api/plan-nodes/{node_id}", h.base))
            .json(&json!({"state": "done", "note": "shipped"}))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 200);
    }
    let detached = h
        .client
        .delete(format!(
            "{}/api/plan-nodes/{root_id}/attach/{pty_id}",
            h.base
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(detached.status(), 200);

    let open: serde_json::Value = h
        .client
        .get(format!("{}/api/repos/{repo_name}/plan-nodes", h.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(open, json!([]));

    let all: serde_json::Value = h
        .client
        .get(format!(
            "{}/api/repos/{repo_name}/plan-nodes?include_closed=true",
            h.base
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(all[0]["state"], "done");
    assert_eq!(all[0]["done_leaves"], 2);

    let history: serde_json::Value = h
        .client
        .get(format!("{}/api/plan-nodes/{root_id}/events", h.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        history.as_array().unwrap().len() >= 3,
        "plan transitions should be auditable"
    );

    let final_state: serde_json::Value = h
        .client
        .get(format!("{}/api/app-state", h.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(final_state["plans"], json!([]));
    let final_session = final_state["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|session| session["id"] == pty_id.to_string())
        .unwrap();
    assert!(final_session["current_plan"].is_null());
}

/// Node-protocol mode: deleting a husk must not require a reachable node.
/// Sessions from the legacy local runtime (node_id NULL) or from a node
/// identity that no longer connects have no process anywhere; DELETE removes
/// the row directly. Only live sessions still demand their owning node.
#[tokio::test]
async fn node_mode_delete_removes_husks_without_a_connected_node() {
    let pool = fresh_pool().await;
    let tmp_repos = tempfile::tempdir().unwrap();
    let state = AppState::new_with_auth(
        pool.clone(),
        tmp_repos.path().to_path_buf(),
        tmp_repos.path().join(".workspaces"),
        tmp_repos.path().join(".library"),
        std::sync::Arc::new(sulion::ingest::Ingester::new()),
        None,
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = app(state.clone());
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    let base = format!("http://{addr}");
    let client = reqwest::Client::new();

    let stale_node = Uuid::new_v4();
    sqlx::query("INSERT INTO dev_nodes (id, display_name, connection_state) VALUES ($1, 'gone', 'disconnected')")
        .bind(stale_node)
        .execute(&pool)
        .await
        .unwrap();

    let legacy_husk = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO pty_sessions (id, repo, working_dir, state, created_at) \
         VALUES ($1, 'r', '/tmp', 'orphaned', NOW())",
    )
    .bind(legacy_husk)
    .execute(&pool)
    .await
    .unwrap();

    let stale_node_husk = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO pty_sessions (id, repo, working_dir, state, node_id, created_at) \
         VALUES ($1, 'r', '/tmp', 'orphaned', $2, NOW())",
    )
    .bind(stale_node_husk)
    .bind(stale_node)
    .execute(&pool)
    .await
    .unwrap();

    let live_on_stale_node = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO pty_sessions (id, repo, working_dir, state, node_id, created_at) \
         VALUES ($1, 'r', '/tmp', 'live', $2, NOW())",
    )
    .bind(live_on_stale_node)
    .bind(stale_node)
    .execute(&pool)
    .await
    .unwrap();

    for husk in [legacy_husk, stale_node_husk] {
        let resp = client
            .delete(format!("{base}/api/sessions/{husk}"))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 204, "husk {husk} must delete without a node");
        let (row_state,): (String,) =
            sqlx::query_as("SELECT state FROM pty_sessions WHERE id = $1")
                .bind(husk)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(row_state, "deleted");
    }

    let resp = client
        .delete(format!("{base}/api/sessions/{live_on_stale_node}"))
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        503,
        "live session on a disconnected node must refuse deletion"
    );
    let (row_state,): (String,) = sqlx::query_as("SELECT state FROM pty_sessions WHERE id = $1")
        .bind(live_on_stale_node)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(row_state, "live");
}

/// Storage-level roundtrip; the former module unit tests exercised the
/// markdown files this table replaced.
#[tokio::test]
async fn future_prompts_roundtrip_in_the_database() {
    use sulion::future_prompts::{self, CreateInput, FuturePromptState, UpdateInput};

    let pool = fresh_pool().await;
    let session = Uuid::new_v4();
    assert_eq!(
        future_prompts::count_pending(&pool, session).await.unwrap(),
        0,
        "empty session counts zero, not an error"
    );

    let first = future_prompts::create(
        &pool,
        session,
        CreateInput {
            text: "first".into(),
        },
    )
    .await
    .unwrap();
    let _second = future_prompts::create(
        &pool,
        session,
        CreateInput {
            text: "second".into(),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        future_prompts::count_pending(&pool, session).await.unwrap(),
        2
    );

    let updated = future_prompts::update(
        &pool,
        session,
        &first.id,
        UpdateInput {
            text: Some("send this next".into()),
            state: Some(FuturePromptState::Sent),
        },
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(updated.text, "send this next");
    assert_eq!(updated.state, FuturePromptState::Sent);
    assert_eq!(updated.created_at, first.created_at);
    assert_eq!(
        future_prompts::count_pending(&pool, session).await.unwrap(),
        1,
        "sent entries drop out of the pending count"
    );

    // Pending entries list first, sent history after.
    let listed = future_prompts::list(&pool, session).await.unwrap();
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[0].text, "second");
    assert_eq!(listed[0].state, FuturePromptState::Pending);
    assert_eq!(listed[1].id, first.id);

    // Another session sees nothing.
    assert!(future_prompts::list(&pool, Uuid::new_v4())
        .await
        .unwrap()
        .is_empty());

    assert!(future_prompts::delete(&pool, session, &first.id)
        .await
        .unwrap());
    assert!(!future_prompts::delete(&pool, session, &first.id)
        .await
        .unwrap());
    assert_eq!(future_prompts::list(&pool, session).await.unwrap().len(), 1);
}

#[tokio::test]
async fn library_entries_roundtrip_in_the_database() {
    let h = Harness::new().await;

    let created: serde_json::Value = h
        .client
        .put(format!("{}/api/library/prompts", h.base))
        .json(&serde_json::json!({"name": "Commit and push", "body": "commit everything"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(created["slug"], "Commit-and-push");
    assert_eq!(created["body"], "commit everything");

    // Same name again: the derived slug must not collide.
    let second: serde_json::Value = h
        .client
        .put(format!("{}/api/library/prompts", h.base))
        .json(&serde_json::json!({"name": "Commit and push", "body": "other"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(second["slug"], "Commit-and-push-2");

    let list: Vec<serde_json::Value> = h
        .client
        .get(format!("{}/api/library/prompts", h.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(list.len(), 2);

    // Kinds are separate namespaces.
    let refs: Vec<serde_json::Value> = h
        .client
        .get(format!("{}/api/library/references", h.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(refs.is_empty());

    // Overwrite keeps created_at and replaces the body.
    let updated: serde_json::Value = h
        .client
        .put(format!("{}/api/library/prompts/Commit-and-push", h.base))
        .json(&serde_json::json!({"name": "Commit and push", "body": "with diff summary"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(updated["created_at"], created["created_at"]);
    assert_eq!(updated["body"], "with diff summary");

    let fetched: serde_json::Value = h
        .client
        .get(format!("{}/api/library/prompts/Commit-and-push", h.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(fetched["body"], "with diff summary");

    let deleted = h
        .client
        .delete(format!("{}/api/library/prompts/Commit-and-push", h.base))
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(deleted, 204);
    let missing = h
        .client
        .get(format!("{}/api/library/prompts/Commit-and-push", h.base))
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(missing, 404);
}

/// A timeline-submitted prompt is stored before delivery and resolves to the
/// projected turn carrying the same text; an identical second submission
/// waits for its own turn rather than sharing the first one.
#[tokio::test]
async fn submitted_prompts_reconcile_against_timeline_turns() {
    use sulion::submitted_prompts;

    let h = Harness::new().await;
    let repo_path = h._tmp_repos.path().join("prompt-repo");
    std::fs::create_dir_all(&repo_path).unwrap();
    let pty = insert_test_pty(&h.state.pool, "prompt-repo", &repo_path).await;
    let session = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO claude_sessions (session_uuid, agent, pty_session_id) \
         VALUES ($1, 'claude-code', $2)",
    )
    .bind(session)
    .bind(pty)
    .execute(&h.state.pool)
    .await
    .unwrap();

    let first =
        submitted_prompts::record(&h.state.pool, pty, Some("claude"), "fix the\nbuild", false)
            .await
            .unwrap();
    let second =
        submitted_prompts::record(&h.state.pool, pty, Some("claude"), "fix the build", false)
            .await
            .unwrap();
    assert_eq!(
        submitted_prompts::reconcile(&h.state.pool).await.unwrap(),
        0
    );

    let listed: serde_json::Value = h
        .client
        .get(format!("{}/api/sessions/{pty}/submitted-prompts", h.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(listed["prompts"].as_array().unwrap().len(), 2);
    assert_eq!(listed["prompts"][0]["state"], "unmatched");

    // One projected turn with the same text, whitespace aside.
    sqlx::query(
        "INSERT INTO timeline_turns \
            (session_uuid, turn_id, turn_ord, preview, user_prompt_text, start_timestamp, \
             end_timestamp, duration_ms, event_count, operation_count, thinking_count, \
             markdown) \
         VALUES ($1, 100, 0, 'fix the build', 'fix the  build', NOW(), NOW(), 0, 1, 0, 0, '')",
    )
    .bind(session)
    .execute(&h.state.pool)
    .await
    .unwrap();
    assert_eq!(
        submitted_prompts::reconcile(&h.state.pool).await.unwrap(),
        1
    );
    assert_eq!(
        submitted_prompts::reconcile(&h.state.pool).await.unwrap(),
        0
    );

    let prompts = submitted_prompts::list(&h.state.pool, pty).await.unwrap();
    let by_id = |id: Uuid| prompts.iter().find(|p| p.id == id).unwrap();
    assert_eq!(by_id(first).state, "matched");
    assert_eq!(
        by_id(first).matched_turn_key.as_deref(),
        Some(format!("{session}:100").as_str())
    );
    assert_eq!(by_id(second).state, "unmatched");

    // The leftover one can be dismissed, and dismissal is idempotent-404.
    let dismissed = h
        .client
        .delete(format!(
            "{}/api/sessions/{pty}/submitted-prompts/{second}",
            h.base
        ))
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(dismissed, 204);
    let again = h
        .client
        .delete(format!(
            "{}/api/sessions/{pty}/submitted-prompts/{second}",
            h.base
        ))
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(again, 404);
    let prompts = submitted_prompts::list(&h.state.pool, pty).await.unwrap();
    assert_eq!(by_id_in(&prompts, second).state, "dismissed");

    let app_state: serde_json::Value = h
        .client
        .get(format!("{}/api/app-state", h.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let view = app_state["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == pty.to_string())
        .unwrap();
    assert_eq!(view["unmatched_prompt_count"], 0);
}

fn by_id_in(
    prompts: &[sulion::submitted_prompts::SubmittedPrompt],
    id: Uuid,
) -> &sulion::submitted_prompts::SubmittedPrompt {
    prompts.iter().find(|p| p.id == id).unwrap()
}

/// The prompt route refuses a running harness that has not reported a
/// session for this launch, and accepts once correlation lands after the
/// launch timestamp. A stale correlation from the previous agent in the
/// same PTY does not count.
#[tokio::test]
async fn prompt_gate_tracks_launch_scoped_correlation() {
    use sulion::submitted_prompts::{prompt_gate, PromptGate};

    let h = Harness::new().await;
    let repo_path = h._tmp_repos.path().join("gate-repo");
    std::fs::create_dir_all(&repo_path).unwrap();
    let pty = insert_test_pty(&h.state.pool, "gate-repo", &repo_path).await;
    let old_session = Uuid::new_v4();
    sqlx::query(
        "UPDATE pty_sessions \
            SET current_session_uuid = $2, current_session_agent = 'claude-code', \
                current_session_correlated_at = NOW() - INTERVAL '1 hour', \
                agent_runtime_agent = 'claude', agent_runtime_state = 'running', \
                agent_runtime_started_at = NOW() - INTERVAL '1 minute' \
          WHERE id = $1",
    )
    .bind(pty)
    .bind(old_session)
    .execute(&h.state.pool)
    .await
    .unwrap();
    assert_eq!(
        prompt_gate(&h.state.pool, pty).await.unwrap(),
        Some(PromptGate::Starting)
    );

    let rejected = h
        .client
        .post(format!("{}/api/sessions/{pty}/prompt", h.base))
        .json(&serde_json::json!({ "text": "hello" }))
        .send()
        .await
        .unwrap();
    assert_eq!(rejected.status(), 400);
    let body: serde_json::Value = rejected.json().await.unwrap();
    assert!(
        body["error"].as_str().unwrap().contains("startup prompt"),
        "{body}"
    );

    sulion::correlate::apply(
        &h.state.pool,
        &sulion::correlate::CorrelateMsg {
            pty_id: pty,
            session_uuid: Uuid::new_v4(),
            agent: "claude-code".into(),
        },
    )
    .await
    .unwrap();
    assert_eq!(prompt_gate(&h.state.pool, pty).await.unwrap(), None);
}

#[tokio::test]
async fn rest_plan_capabilities_tree_filtering_app_state_and_flow_metrics() {
    let h = Harness::new().await;
    let repo_path = h._tmp_repos.path().join("cap-repo");
    std::fs::create_dir_all(&repo_path).unwrap();
    let pty = insert_test_pty(&h.state.pool, "cap-repo", &repo_path).await;

    // Create a capability root and attach the PTY to it.
    let cap_resp = h
        .client
        .post(format!("{}/api/repos/cap-repo/plan-nodes", h.base))
        .json(&serde_json::json!({
            "kind": "capability",
            "title": "Rendering",
            "body": "Core rendering pipeline.",
            "state": "active",
            "attach_pty_id": pty,
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(cap_resp.status(), 201);
    let cap: serde_json::Value = cap_resp.json().await.unwrap();
    let cap_id = cap["id"].as_str().unwrap();
    assert_eq!(cap["kind"], "capability");
    assert_eq!(cap["state"], "active");
    assert_eq!(cap["dispatchable"], false);

    // An empty active capability does not count as WIP or burndown work in flow metrics.
    let metrics_empty: serde_json::Value = h
        .client
        .get(format!("{}/api/metrics", h.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(metrics_empty["flow"]["wip"], 0);
    assert!(metrics_empty["flow"]["burndowns"]
        .as_array()
        .unwrap()
        .is_empty());

    // Dispatching a capability via REST returns 400.
    let bad_dispatch = h
        .client
        .post(format!("{}/api/plan-nodes/{cap_id}/dispatch", h.base))
        .json(&serde_json::json!({ "agent": "claude" }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_dispatch.status(), 400);

    // Add one done task and one in_progress task under the capability.
    let done_task: serde_json::Value = h
        .client
        .post(format!("{}/api/repos/cap-repo/plan-nodes", h.base))
        .json(&serde_json::json!({
            "parent_id": cap_id,
            "title": "Initial canvas",
            "state": "done",
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let done_task_id = done_task["id"].as_str().unwrap();

    let wip_task: serde_json::Value = h
        .client
        .post(format!("{}/api/repos/cap-repo/plan-nodes", h.base))
        .json(&serde_json::json!({
            "parent_id": cap_id,
            "title": "Zoom controls",
            "state": "in_progress",
            "size": "m",
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let wip_task_id = wip_task["id"].as_str().unwrap();

    // Default tree hides the done task under the capability, keeping rollup 1/2.
    let tree: serde_json::Value = h
        .client
        .get(format!("{}/api/repos/cap-repo/plan-nodes/tree", h.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let tree_nodes = tree.as_array().unwrap();
    assert!(tree_nodes.iter().any(|n| n["id"] == cap_id
        && n["kind"] == "capability"
        && n["done_leaves"] == 1
        && n["total_leaves"] == 2));
    assert!(tree_nodes
        .iter()
        .any(|n| n["id"] == wip_task_id && n["kind"] == "task"));
    assert!(!tree_nodes.iter().any(|n| n["id"] == done_task_id));

    // `?include_closed=true` reveals the done task.
    let tree_all: serde_json::Value = h
        .client
        .get(format!(
            "{}/api/repos/cap-repo/plan-nodes/tree?include_closed=true",
            h.base
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(tree_all
        .as_array()
        .unwrap()
        .iter()
        .any(|n| n["id"] == done_task_id));

    // App state carries `kind` on both top-level `plans` and `sessions[*].current_plan`.
    let app_state: serde_json::Value = h
        .client
        .get(format!("{}/api/app-state", h.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let plan_root = app_state["plans"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == cap_id)
        .unwrap();
    assert_eq!(plan_root["kind"], "capability");
    assert_eq!(plan_root["done_leaves"], 1);
    assert_eq!(plan_root["total_leaves"], 2);

    let session_view = app_state["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == pty.to_string())
        .unwrap();
    assert_eq!(session_view["current_plan"]["kind"], "capability");
    assert_eq!(session_view["current_plan"]["done_leaves"], 1);
    assert_eq!(session_view["current_plan"]["total_leaves"], 2);

    // Metrics flow counts only the task leaves (wip=1 from Zoom controls).
    let metrics: serde_json::Value = h
        .client
        .get(format!("{}/api/metrics", h.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(metrics["flow"]["wip"], 1);
}
