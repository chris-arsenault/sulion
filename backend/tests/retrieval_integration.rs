#![cfg(feature = "integration-tests")]

//! Retrieval service integration tests: real Postgres with pgvector (the
//! harness image), real axum stack, a stub embedding service in-process.

use chrono::Utc;
use reqwest::StatusCode;
use ring::digest;
use serde_json::json;
use sulion::{db, retrieval};
use tokio::net::TcpListener;
use uuid::Uuid;

#[path = "retrieval_integration/brain.rs"]
mod brain;
#[path = "retrieval_integration/episodes.rs"]
mod episodes;
#[path = "retrieval_integration/phase4_evidence.rs"]
mod phase4_evidence;
#[path = "retrieval_integration/plan_provenance.rs"]
mod plan_provenance;
#[path = "retrieval_integration/regression_harness.rs"]
mod regression_harness;
#[path = "retrieval_integration/topics.rs"]
mod topics;

fn test_db_url() -> Option<String> {
    std::env::var("SULION_TEST_DB").ok()
}

async fn fresh_pool() -> db::Pool {
    let url = test_db_url().expect("SULION_TEST_DB");
    let pool = db::connect(&url).await.expect("connect");
    db::run_migrations(&pool).await.expect("migrate");
    sqlx::query(
        "TRUNCATE retrieval_embedding_backfills, retrieval_embedding_sources, retrieval_embeddings, \
         brain_memories, brain_episodes, brain_inquiries, brain_recall_events, \
         brain_reviewed_turns, brain_reviewed_plan_events, brain_reviewed_deployments, \
         brain_backfill_state, brain_cognition_sessions, \
         plan_events, plan_attachments, plan_node_diagrams, plan_evidence, plan_node_basis, \
         plan_entries, plan_dependencies, plan_embeddings, plan_nodes, session_activity_state, \
         events, event_blocks, timeline_turns, \
         timeline_operations, timeline_file_touches, timeline_items, timeline_child_links, \
         timeline_session_state, claude_sessions, pty_sessions, workspaces \
         RESTART IDENTITY CASCADE",
    )
    .execute(&pool)
    .await
    .expect("truncate retrieval test tables");
    pool
}

struct Harness {
    base: String,
    client: reqwest::Client,
    state: std::sync::Arc<retrieval::RetrievalState>,
}

impl Harness {
    async fn new(pool: db::Pool) -> Self {
        let state = retrieval::RetrievalState::from_pool_for_tests(pool, "test-token");
        Self::from_state(state).await
    }

    async fn new_with_config(pool: db::Pool, config: retrieval::RetrievalConfig) -> Self {
        let state = retrieval::RetrievalState::from_pool_with_config_for_tests(pool, config);
        Self::from_state(state).await
    }

    async fn from_state(state: std::sync::Arc<retrieval::RetrievalState>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let router = retrieval::app(state.clone());
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        Self {
            base: format!("http://{addr}"),
            client: reqwest::Client::new(),
            state,
        }
    }

    fn auth(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        request.bearer_auth("test-token")
    }
}

async fn start_embedding_server() -> String {
    async fn embeddings(
        axum::Json(body): axum::Json<serde_json::Value>,
    ) -> axum::Json<serde_json::Value> {
        let input = body["input"].as_array().cloned().unwrap_or_default();
        let data = input
            .into_iter()
            .enumerate()
            .map(|(index, value)| {
                let text = value.as_str().unwrap_or_default();
                // One-hot at the production width: the vector column is
                // fixed at 1024 by migration, so the stub must match it.
                let hot = if text.contains("semantic retrieval") {
                    0
                } else if text.contains("exec_command") {
                    1
                } else {
                    2
                };
                let mut embedding = vec![0.0_f32; 1024];
                embedding[hot] = 1.0;
                json!({
                    "object": "embedding",
                    "index": index,
                    "embedding": embedding,
                })
            })
            .collect::<Vec<_>>();
        axum::Json(json!({
            "object": "list",
            "data": data,
            "model": "test-embed",
            "usage": { "prompt_tokens": 0, "total_tokens": 0 }
        }))
    }

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = axum::Router::new().route("/v1/embeddings", axum::routing::post(embeddings));
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{addr}")
}

#[tokio::test]
async fn retrieval_auth_is_required() {
    let Some(_) = test_db_url() else {
        eprintln!("skipping: SULION_TEST_DB not set");
        return;
    };
    let pool = fresh_pool().await;
    let h = Harness::new(pool).await;
    let resp = h
        .client
        .get(format!("{}/v1/context?repo=sulion", h.base))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    let query_credential = h
        .client
        .get(format!("{}/v1/context?access_token=test-token", h.base))
        .send()
        .await
        .unwrap();
    assert_eq!(query_credential.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn context_defaults_to_repo_scope_from_header() {
    let Some(_) = test_db_url() else {
        eprintln!("skipping: SULION_TEST_DB not set");
        return;
    };
    let pool = fresh_pool().await;
    let h = Harness::new(pool).await;
    let body: serde_json::Value = h
        .auth(
            h.client
                .get(format!("{}/v1/context", h.base))
                .header("x-sulion-repo", "sulion"),
        )
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(body["scope"], "repo");
    assert_eq!(body["repo"], "sulion");
}

#[tokio::test]
async fn reopen_an_operation_and_find_only_the_original_archived_prompt() {
    let pool = fresh_pool().await;
    let session = seed_retrieval_fixture(&pool).await;
    let h = Harness::new(pool.clone()).await;
    let url = format!(
        "{}/v1/operations?agent_session_uuid={session}&turn_id=10&operation_ord=0",
        h.base
    );
    let operation: serde_json::Value = h
        .auth(h.client.get(&url))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(operation["status"], "retained");
    assert_eq!(
        operation["content"],
        "command output mentions retrieval api"
    );
    sqlx::query("UPDATE claude_sessions SET purged_at = NOW() WHERE session_uuid=$1")
        .bind(session)
        .execute(&pool)
        .await
        .unwrap();
    let operation: serde_json::Value = h
        .auth(h.client.get(&url))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(operation["status"], "archived");
    assert!(operation["content"].is_null());
    for (q, expected_count) in [("build retrieval", 1), ("assistant evidence", 0)] {
        let response: serde_json::Value = h
            .auth(h.client.get(format!("{}/v1/search", h.base)).query(&[
                ("q", q),
                ("scope", "repo"),
                ("repo", "sulion"),
                ("search_mode", "lexical"),
                ("include", "user-only"),
            ]))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        let hits = response["results"].as_array().unwrap();
        assert_eq!(hits.len(), expected_count);
        if let Some(hit) = hits.first() {
            assert_eq!(hit["source_kind"], "user_prompt");
            assert_eq!(hit["snippet"], "build retrieval");
        }
    }
}

#[tokio::test]
async fn observed_command_outcomes_include_rejections_inside_successful_shells() {
    let pool = fresh_pool().await;
    let session = seed_retrieval_fixture(&pool).await;
    for (i, (command, exit, output)) in [
        (
            "sulion plan patch ... | head",
            0,
            "sulion plan: select the plan and reason once for the whole batch",
        ),
        (
            "cargo fmt && cargo test",
            101,
            "assertion failed: expected 2\ntest result: FAILED",
        ),
        ("rg --files missing", 1, ""),
        (
            "with-cred -- gh run list",
            66,
            "with-cred: denied (pty, tool, secret_id)",
        ),
    ]
    .iter()
    .enumerate()
    {
        sqlx::query("INSERT INTO timeline_operations(session_uuid,turn_id,operation_ord,pair_id,name,input,result_content,result_payload)
          VALUES ($1,10,$2,$3,'exec_command',$4,$5,$6)")
            .bind(session).bind(i as i32+1).bind(format!("call-{i}")).bind(json!({"cmd":command}))
            .bind(output).bind(json!({"exit_code":exit})).execute(&pool).await.unwrap();
    }
    let rows = serde_json::to_value(sulion::metrics::tool_outcomes(&pool).await.unwrap()).unwrap();
    for expected in [
        "Plan command rejected",
        "Test failed",
        "Negative lookup",
        "Credential denied",
    ] {
        let row = rows
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["outcome"] == expected)
            .unwrap();
        assert_eq!(row["calls"], 1);
        assert_eq!(row["tool_total"], 5);
        assert_eq!(row["examples"][0]["session"], session.to_string());
    }

    // Shell-wrapped rg returning 1 is a negative lookup, and non-shell tools
    // with retained non-error results are Completed rather than Outcome unknown.
    sqlx::query("INSERT INTO timeline_operations(session_uuid,turn_id,operation_ord,pair_id,name,input,result_content,result_payload)
      VALUES ($1,10,10,'call-sh-rg','exec_command',$2,'',$3),
             ($1,10,11,'call-read','read_file',$4,'file contents',NULL)")
        .bind(session)
        .bind(json!({"cmd": "/bin/bash -lc 'rg missing_symbol backend/src'"}))
        .bind(json!({"exit_code": 1}))
        .bind(json!({"file_path": "backend/src/main.rs"}))
        .execute(&pool)
        .await
        .unwrap();
    let updated =
        serde_json::to_value(sulion::metrics::tool_outcomes(&pool).await.unwrap()).unwrap();
    let neg = updated
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["tool"] == "exec_command" && r["outcome"] == "Negative lookup")
        .unwrap();
    assert_eq!(neg["calls"], 2);
    let read_ok = updated
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["tool"] == "read_file" && r["outcome"] == "Completed")
        .unwrap();
    assert_eq!(read_ok["calls"], 1);
}

#[tokio::test]
async fn lexical_search_returns_assistant_evidence_in_current_repo() {
    let Some(_) = test_db_url() else {
        eprintln!("skipping: SULION_TEST_DB not set");
        return;
    };
    let pool = fresh_pool().await;
    let session_uuid = seed_retrieval_fixture(&pool).await;
    let h = Harness::new(pool).await;

    let body: serde_json::Value = h
        .auth(
            h.client
                .get(format!("{}/v1/search", h.base))
                .query(&[
                    ("q", "retrieval api"),
                    ("search_mode", "lexical"),
                    ("limit", "5"),
                ])
                .header("x-sulion-repo", "sulion"),
        )
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();

    let results = body["results"].as_array().unwrap();
    assert_eq!(results.len(), 1, "{body:#}");
    assert_eq!(results[0]["source_kind"], "assistant_text");
    assert_eq!(results[0]["agent_session_uuid"], session_uuid.to_string());
    assert!(results[0]["snippet"]
        .as_str()
        .unwrap()
        .contains("retrieval api"));
    assert_eq!(
        results[0]["evidence"]["file_touches"][0]["path"],
        "backend/src/retrieval.rs"
    );
    assert_eq!(
        results[0]["evidence"]["operations"]
            .as_array()
            .unwrap()
            .len(),
        0,
        "{body:#}"
    );
}

#[tokio::test]
async fn default_search_excludes_tools_until_opted_in() {
    let Some(_) = test_db_url() else {
        eprintln!("skipping: SULION_TEST_DB not set");
        return;
    };
    let pool = fresh_pool().await;
    seed_retrieval_fixture(&pool).await;
    let h = Harness::new(pool).await;

    let default_body: serde_json::Value = h
        .auth(
            h.client
                .get(format!("{}/v1/search", h.base))
                .query(&[("q", "command output"), ("search_mode", "lexical")])
                .header("x-sulion-repo", "sulion"),
        )
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(default_body["results"].as_array().unwrap().len(), 0);

    let tool_body_without_low_value: serde_json::Value = h
        .auth(
            h.client
                .get(format!("{}/v1/search", h.base))
                .query(&[
                    ("q", "command output"),
                    ("search_mode", "lexical"),
                    ("include", "tool_result"),
                ])
                .header("x-sulion-repo", "sulion"),
        )
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        tool_body_without_low_value["results"]
            .as_array()
            .unwrap()
            .len(),
        0,
        "{tool_body_without_low_value:#}"
    );

    let tool_body: serde_json::Value = h
        .auth(
            h.client
                .get(format!("{}/v1/search", h.base))
                .query(&[
                    ("q", "command output"),
                    ("search_mode", "lexical"),
                    ("include", "tool_result"),
                    ("include_low_value", "true"),
                ])
                .header("x-sulion-repo", "sulion"),
        )
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let results = tool_body["results"].as_array().unwrap();
    assert_eq!(results.len(), 1, "{tool_body:#}");
    assert_eq!(results[0]["source_kind"], "tool_result");
    assert_eq!(results[0]["tool"]["name"], "exec_command");
}

#[tokio::test]
async fn lexical_search_handles_oversized_text_without_vectorizing_it() {
    let Some(_) = test_db_url() else {
        eprintln!("skipping: SULION_TEST_DB not set");
        return;
    };
    let pool = fresh_pool().await;
    let session_uuid = seed_retrieval_fixture(&pool).await;
    seed_oversized_retrieval_text(&pool, session_uuid).await;
    let h = Harness::new(pool).await;

    let missing: serde_json::Value = h
        .auth(
            h.client
                .get(format!("{}/v1/search", h.base))
                .query(&[
                    ("q", "definitely-not-in-the-oversized-block"),
                    ("search_mode", "lexical"),
                    ("include", "assistant,tool_result"),
                    ("limit", "5"),
                ])
                .header("x-sulion-repo", "sulion"),
        )
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(missing["results"].as_array().unwrap().len(), 0);

    let matched: serde_json::Value = h
        .auth(
            h.client
                .get(format!("{}/v1/search", h.base))
                .query(&[
                    ("q", "oversized lexical guard"),
                    ("search_mode", "lexical"),
                    ("include", "assistant"),
                    ("limit", "5"),
                ])
                .header("x-sulion-repo", "sulion"),
        )
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let results = matched["results"].as_array().unwrap();
    assert_eq!(results.len(), 1, "{matched:#}");
    assert_eq!(results[0]["source_kind"], "assistant_text");
    assert!(
        results[0]["snippet"]
            .as_str()
            .unwrap()
            .contains("oversized lexical guard"),
        "{matched:#}"
    );
}

#[tokio::test]
async fn tool_category_filter_requires_low_value_opt_in_for_exec() {
    let Some(_) = test_db_url() else {
        eprintln!("skipping: SULION_TEST_DB not set");
        return;
    };
    let pool = fresh_pool().await;
    seed_retrieval_fixture(&pool).await;
    let h = Harness::new(pool).await;

    let default_body: serde_json::Value = h
        .auth(
            h.client
                .get(format!("{}/v1/search", h.base))
                .query(&[
                    ("q", "rg semantic"),
                    ("search_mode", "lexical"),
                    ("tool_category", "utility"),
                ])
                .header("x-sulion-repo", "sulion"),
        )
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        default_body["results"].as_array().unwrap().len(),
        0,
        "{default_body:#}"
    );

    let body: serde_json::Value = h
        .auth(
            h.client
                .get(format!("{}/v1/search", h.base))
                .query(&[
                    ("q", "rg semantic"),
                    ("search_mode", "lexical"),
                    ("tool_category", "utility"),
                    ("include_low_value", "true"),
                ])
                .header("x-sulion-repo", "sulion"),
        )
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let results = body["results"].as_array().unwrap();
    assert_eq!(results.len(), 1, "{body:#}");
    assert_eq!(results[0]["source_kind"], "tool_call");
}

#[tokio::test]
async fn startup_schedules_initial_backfill_when_source_state_is_empty() {
    let Some(url) = test_db_url() else {
        eprintln!("skipping: SULION_TEST_DB not set");
        return;
    };
    let pool = fresh_pool().await;
    seed_retrieval_fixture(&pool).await;

    let config = retrieval::RetrievalConfig {
        listen: "127.0.0.1:0".parse().unwrap(),
        db_url: url,
        token: "test-token".to_string(),
        embedding_service_url: "http://127.0.0.1:1".to_string(),
        embedding_model: "test-embed".to_string(),
        embedding_dimensions: 1024,
        embedding_batch_size: 8,
        embedding_max_chars: 6000,
        embedding_chunk_max: 10,
        semantic_min_score: 0.0,
        background_index_seconds: None,
    };
    let _state = retrieval::RetrievalState::from_config(config.clone())
        .await
        .unwrap();

    let scheduled: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) \
           FROM retrieval_embedding_backfills \
          WHERE status = 'running'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    // One run per source family: event blocks, operation results, and the
    // turn digests (and archived user prompts) of purged sessions.
    assert_eq!(scheduled, 3);

    let _second_state = retrieval::RetrievalState::from_config(config)
        .await
        .unwrap();
    let still_scheduled: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM retrieval_embedding_backfills")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(still_scheduled, 3);
}

#[tokio::test]
async fn reindex_marks_pending_and_worker_refreshes_stale_hashes() {
    let Some(_) = test_db_url() else {
        eprintln!("skipping: SULION_TEST_DB not set");
        return;
    };
    let embedding_url = start_embedding_server().await;
    let pool = fresh_pool().await;
    let session_uuid = seed_retrieval_fixture(&pool).await;
    let h = Harness::new_with_config(
        pool.clone(),
        retrieval::RetrievalConfig {
            listen: "127.0.0.1:0".parse().unwrap(),
            db_url: String::new(),
            token: "test-token".to_string(),
            embedding_service_url: embedding_url,
            embedding_model: "test-embed".to_string(),
            embedding_dimensions: 1024,
            embedding_batch_size: 8,
            embedding_max_chars: 6000,
            embedding_chunk_max: 10,
            semantic_min_score: 0.0,
            background_index_seconds: None,
        },
    )
    .await;

    let marked: serde_json::Value = h
        .auth(
            h.client
                .post(format!("{}/v1/reindex", h.base))
                .json(&json!({ "repo": "sulion", "limit": 10 })),
        )
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(marked["backfills_started"], 3, "{marked:#}");
    assert_eq!(marked["sources_seen"], 0, "{marked:#}");
    assert_eq!(marked["sources_marked_pending"], 0, "{marked:#}");
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM retrieval_embeddings")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );

    let refreshed: serde_json::Value = h
        .auth(
            h.client
                .post(format!("{}/v1/reindex", h.base))
                .json(&json!({ "repo": "sulion" })),
        )
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(refreshed["backfills_started"], 3, "{refreshed:#}");

    retrieval::run_indexer_once_for_tests(&h.state, 10)
        .await
        .unwrap();
    let indexed_count = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM retrieval_embeddings")
        .fetch_one(&pool)
        .await
        .unwrap();
    // Only assistant_text is embedded: standalone tool_call vectors are dropped
    // and non-error exec_command tool_results are not embedded.
    assert_eq!(indexed_count, 1);
    let tool_call_vectors: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM retrieval_embeddings WHERE source_kind = 'tool_call'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(tool_call_vectors, 0);

    let semantic_tool_call: serde_json::Value = h
        .auth(
            h.client
                .get(format!("{}/v1/search", h.base))
                .query(&[
                    ("q", "semantic retrieval"),
                    ("search_mode", "semantic"),
                    ("include", "tool_call"),
                    ("include_low_value", "true"),
                ])
                .header("x-sulion-repo", "sulion"),
        )
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        semantic_tool_call["results"].as_array().unwrap().len(),
        0,
        "{semantic_tool_call:#}"
    );

    // Lexical tool_call search still finds exec_command rows when opted in.
    let lexical_tool_call: serde_json::Value = h
        .auth(
            h.client
                .get(format!("{}/v1/search", h.base))
                .query(&[
                    ("q", "rg semantic"),
                    ("search_mode", "lexical"),
                    ("include", "tools"),
                    ("include_low_value", "true"),
                ])
                .header("x-sulion-repo", "sulion"),
        )
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let lexical_tool_results = lexical_tool_call["results"].as_array().unwrap();
    assert_eq!(lexical_tool_results.len(), 1, "{lexical_tool_call:#}");
    assert_eq!(lexical_tool_results[0]["source_kind"], "tool_call");
    assert_eq!(lexical_tool_results[0]["tool"]["name"], "exec_command");

    let status: serde_json::Value = h
        .auth(h.client.get(format!("{}/v1/index/status", h.base)))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(status["pending_sources"], 0, "{status:#}");

    sqlx::query(
        "UPDATE event_blocks \
            SET text = 'The semantic retrieval updated text should refresh stale embeddings.' \
          WHERE session_uuid = $1 AND byte_offset = 10 AND ord = 0",
    )
    .bind(session_uuid)
    .execute(&pool)
    .await
    .unwrap();

    retrieval::run_indexer_once_for_tests(&h.state, 10)
        .await
        .unwrap();
    let updated_hashes: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM retrieval_embeddings WHERE content_hash = $1")
            .bind(hash_text(
                "The semantic retrieval updated text should refresh stale embeddings.",
            ))
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(updated_hashes, 1);

    let semantic: serde_json::Value = h
        .auth(
            h.client
                .get(format!("{}/v1/search", h.base))
                .query(&[
                    ("q", "semantic retrieval"),
                    ("search_mode", "semantic"),
                    ("include", "assistant"),
                ])
                .header("x-sulion-repo", "sulion"),
        )
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let results = semantic["results"].as_array().unwrap();
    assert_eq!(results.len(), 1, "{semantic:#}");
    assert_eq!(results[0]["agent_session_uuid"], session_uuid.to_string());
}

#[tokio::test]
async fn indexing_batch_rolls_back_embeddings_when_source_finalization_fails() {
    let Some(_) = test_db_url() else {
        eprintln!("skipping: SULION_TEST_DB not set");
        return;
    };
    let embedding_url = start_embedding_server().await;
    let pool = fresh_pool().await;
    seed_retrieval_fixture(&pool).await;
    let h = Harness::new_with_config(
        pool.clone(),
        retrieval::RetrievalConfig {
            listen: "127.0.0.1:0".parse().unwrap(),
            db_url: String::new(),
            token: "test-token".to_string(),
            embedding_service_url: embedding_url,
            embedding_model: "test-embed".to_string(),
            embedding_dimensions: 1024,
            embedding_batch_size: 8,
            embedding_max_chars: 6000,
            embedding_chunk_max: 10,
            semantic_min_score: 0.0,
            background_index_seconds: None,
        },
    )
    .await;

    h.auth(
        h.client
            .post(format!("{}/v1/reindex", h.base))
            .json(&json!({ "repo": "sulion" })),
    )
    .send()
    .await
    .unwrap()
    .error_for_status()
    .unwrap();

    // Force the final source-state update to fail after its embedding upsert.
    // The whole indexing batch must roll back, leaving no partial embeddings.
    sqlx::query(
        "ALTER TABLE retrieval_embedding_sources \
         ADD CONSTRAINT retrieval_embedding_sources_test_reject_indexed \
         CHECK (index_status <> 'indexed')",
    )
    .execute(&pool)
    .await
    .unwrap();
    let result = retrieval::run_indexer_once_for_tests(&h.state, 10).await;
    sqlx::query(
        "ALTER TABLE retrieval_embedding_sources \
         DROP CONSTRAINT retrieval_embedding_sources_test_reject_indexed",
    )
    .execute(&pool)
    .await
    .unwrap();

    assert!(result.is_err());
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM retrieval_embeddings")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
}

#[tokio::test]
async fn reset_endpoint_wipes_index_and_reschedules_backfill() {
    let Some(_) = test_db_url() else {
        eprintln!("skipping: SULION_TEST_DB not set");
        return;
    };
    let embedding_url = start_embedding_server().await;
    let pool = fresh_pool().await;
    seed_retrieval_fixture(&pool).await;
    let h = Harness::new_with_config(
        pool.clone(),
        retrieval::RetrievalConfig {
            listen: "127.0.0.1:0".parse().unwrap(),
            db_url: String::new(),
            token: "test-token".to_string(),
            embedding_service_url: embedding_url,
            embedding_model: "test-embed".to_string(),
            embedding_dimensions: 1024,
            embedding_batch_size: 8,
            embedding_max_chars: 6000,
            embedding_chunk_max: 10,
            semantic_min_score: 0.0,
            background_index_seconds: None,
        },
    )
    .await;

    // Build an index: assistant_text only (standalone tool_call vectors are dropped).
    h.auth(
        h.client
            .post(format!("{}/v1/reindex", h.base))
            .json(&json!({ "repo": "sulion" })),
    )
    .send()
    .await
    .unwrap()
    .error_for_status()
    .unwrap();
    retrieval::run_indexer_once_for_tests(&h.state, 10)
        .await
        .unwrap();
    let before = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM retrieval_embeddings")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(before, 1);

    // Reset is refused without confirmation.
    let unconfirmed = h
        .auth(
            h.client
                .post(format!("{}/v1/index/reset", h.base))
                .json(&json!({})),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(unconfirmed.status(), StatusCode::BAD_REQUEST);

    // Confirmed reset wipes the index and reschedules a fresh backfill.
    let body: serde_json::Value = h
        .auth(
            h.client
                .post(format!("{}/v1/index/reset", h.base))
                .json(&json!({ "confirm": true })),
        )
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(body["embeddings_deleted"], 1, "{body:#}");
    assert_eq!(body["backfills_started"], 3, "{body:#}");
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM retrieval_embeddings")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );

    // The rescheduled backfill rebuilds under the same rules.
    retrieval::run_indexer_once_for_tests(&h.state, 10)
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM retrieval_embeddings")
            .fetch_one(&pool)
            .await
            .unwrap(),
        1
    );
}

#[tokio::test]
async fn repo_scope_does_not_narrow_to_current_agent_session_header() {
    let Some(_) = test_db_url() else {
        eprintln!("skipping: SULION_TEST_DB not set");
        return;
    };
    let pool = fresh_pool().await;
    let evidence_session_uuid = seed_retrieval_fixture(&pool).await;
    let current_session_uuid = seed_empty_session(&pool, "sulion").await;
    let h = Harness::new(pool).await;

    let body: serde_json::Value = h
        .auth(
            h.client
                .get(format!("{}/v1/search", h.base))
                .query(&[
                    ("q", "retrieval api"),
                    ("search_mode", "lexical"),
                    ("limit", "5"),
                ])
                .header("x-sulion-repo", "sulion")
                .header(
                    "x-sulion-agent-session-id",
                    current_session_uuid.to_string(),
                ),
        )
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();

    let results = body["results"].as_array().unwrap();
    assert_eq!(results.len(), 1, "{body:#}");
    assert_eq!(
        results[0]["agent_session_uuid"],
        evidence_session_uuid.to_string()
    );
}

#[tokio::test]
async fn file_history_uses_existing_timeline_file_touches() {
    let Some(_) = test_db_url() else {
        eprintln!("skipping: SULION_TEST_DB not set");
        return;
    };
    let pool = fresh_pool().await;
    seed_retrieval_fixture(&pool).await;
    let h = Harness::new(pool).await;

    let body: serde_json::Value = h
        .auth(
            h.client
                .get(format!("{}/v1/files/history", h.base))
                .query(&[
                    ("repo", "sulion"),
                    ("path", "backend/src/retrieval.rs"),
                    ("limit", "10"),
                ]),
        )
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();

    let items = body.as_array().unwrap();
    assert_eq!(items.len(), 1, "{body:#}");
    assert_eq!(items[0]["is_write"], true);
}

async fn seed_retrieval_fixture(pool: &db::Pool) -> Uuid {
    seed_owned_fixture(pool, "personal").await
}

async fn seed_owned_fixture(pool: &db::Pool, tenant: &str) -> Uuid {
    let pty_id = Uuid::new_v4();
    let session_uuid = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query("INSERT INTO session_owners(id,tenant_id) VALUES($1,$2)")
        .bind(pty_id)
        .bind(tenant)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO pty_sessions (id, repo, working_dir, state) VALUES ($1, 'sulion', '/repo', 'dead')",
    )
    .bind(pty_id)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO claude_sessions (session_uuid, pty_session_id, agent, started_at) \
         VALUES ($1, $2, 'codex', $3)",
    )
    .bind(session_uuid)
    .bind(pty_id)
    .bind(now)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO agent_session_metadata (session_uuid, agent, model, cwd) \
         VALUES ($1, 'codex', 'test-model', '/home/sulion/repos/sulion')",
    )
    .bind(session_uuid)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO events \
            (session_uuid, byte_offset, timestamp, kind, payload, agent, speaker, content_kind, search_text) \
         VALUES ($1, 10, $2, 'message', $3, 'codex', 'assistant', 'text', 'retrieval api')",
    )
    .bind(session_uuid)
    .bind(now)
    .bind(json!({ "test": true }))
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO event_blocks (session_uuid, byte_offset, ord, kind, text) \
         VALUES ($1, 10, 0, 'text', 'The semantic retrieval api should find assistant evidence by repo.')",
    )
    .bind(session_uuid)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO timeline_turns \
            (session_uuid, turn_id, turn_ord, preview, user_prompt_text, start_timestamp, end_timestamp, \
             duration_ms, event_count, operation_count, thinking_count, has_errors, markdown) \
         VALUES ($1, 10, 0, 'retrieval work', 'build retrieval', $2, $2, 0, 1, 1, 0, false, \
                 'The retrieval api should find assistant evidence by repo.')",
    )
    .bind(session_uuid)
    .bind(now)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO timeline_operations \
            (session_uuid, turn_id, operation_ord, pair_id, name, operation_type, operation_category, \
             input, result_content, result_payload, result_is_error, is_error, is_pending) \
         VALUES ($1, 10, 0, 'op-1', 'exec_command', 'exec_command', 'utility', \
                 $2, 'command output mentions retrieval api', $3, false, false, false)",
    )
    .bind(session_uuid)
    .bind(json!({ "cmd": "rg semantic retrieval api" }))
    .bind(json!({ "stdout": "command output mentions retrieval api" }))
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO timeline_file_touches \
            (session_uuid, turn_id, touch_ord, operation_ord, repo_name, repo_rel_path, touch_kind, is_write) \
         VALUES ($1, 10, 0, 0, 'sulion', 'backend/src/retrieval.rs', 'write', true)",
    )
    .bind(session_uuid)
    .execute(pool)
    .await
    .unwrap();
    session_uuid
}

async fn seed_oversized_retrieval_text(pool: &db::Pool, session_uuid: Uuid) {
    let now = Utc::now();
    let oversized = format!("oversized lexical guard {}", "x".repeat(1_050_000));
    sqlx::query(
        "INSERT INTO events \
            (session_uuid, byte_offset, timestamp, kind, payload, agent, speaker, content_kind, search_text) \
         VALUES ($1, 20, $2, 'message', $3, 'codex', 'assistant', 'text', 'oversized lexical guard')",
    )
    .bind(session_uuid)
    .bind(now)
    .bind(json!({ "test": true, "oversized": true }))
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO event_blocks (session_uuid, byte_offset, ord, kind, text) \
         VALUES ($1, 20, 0, 'text', $2)",
    )
    .bind(session_uuid)
    .bind(&oversized)
    .execute(pool)
    .await
    .unwrap();

    sqlx::query(
        "UPDATE timeline_operations \
            SET result_content = $2, result_payload = NULL \
          WHERE session_uuid = $1 AND turn_id = 10 AND operation_ord = 0",
    )
    .bind(session_uuid)
    .bind("y".repeat(1_050_000))
    .execute(pool)
    .await
    .unwrap();
}

fn hash_text(text: &str) -> String {
    let hash = digest::digest(&digest::SHA256, text.as_bytes());
    hash.as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

async fn seed_empty_session(pool: &db::Pool, repo: &str) -> Uuid {
    let pty_id = Uuid::new_v4();
    let session_uuid = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query(
        "INSERT INTO pty_sessions (id, repo, working_dir, state) VALUES ($1, $2, '/repo', 'dead')",
    )
    .bind(pty_id)
    .bind(repo)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO claude_sessions (session_uuid, pty_session_id, agent, started_at) \
         VALUES ($1, $2, 'codex', $3)",
    )
    .bind(session_uuid)
    .bind(pty_id)
    .bind(now)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO agent_session_metadata (session_uuid, agent, model, cwd) \
         VALUES ($1, 'codex', 'test-model', $2)",
    )
    .bind(session_uuid)
    .bind(format!("/home/sulion/repos/{repo}"))
    .execute(pool)
    .await
    .unwrap();
    session_uuid
}

#[tokio::test]
async fn cli_tenant_scope_is_applied_before_search_and_direct_lookup() {
    let pool = fresh_pool().await;
    let personal = seed_owned_fixture(&pool, "personal").await;
    let bot = seed_owned_fixture(&pool, "sulion").await;
    let h = Harness::new(pool.clone()).await;
    let pty = |id| {
        sqlx::query_scalar::<_, Uuid>(
            "SELECT pty_session_id FROM claude_sessions WHERE session_uuid=$1",
        )
        .bind(id)
        .fetch_one(&pool)
    };
    let me = pty(personal).await.unwrap();
    let them = pty(bot).await.unwrap();
    for (caller, options, expected) in [
        (me, vec![], vec![personal]),
        (them, vec![], vec![bot]),
        (me, vec!["--tenant", "sulion"], vec![bot]),
        (them, vec!["--tenant", "personal"], vec![personal]),
        (me, vec!["--tenant", "testament"], vec![]),
        (me, vec!["--all-tenants"], vec![personal, bot]),
    ] {
        let out = tokio::process::Command::new(env!("CARGO_BIN_EXE_sulion"))
            .env_clear()
            .env("SULION_RETRIEVAL_URL", &h.base)
            .env("SULION_RETRIEVAL_TOKEN", "test-token")
            .env("SULION_PTY_ID", caller.to_string())
            .args([
                "retrieve",
                "search",
                "retrieval api",
                "--mode",
                "lexical",
                "--repo",
                "sulion",
                "--json",
            ])
            .args(options)
            .output()
            .await
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let data: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        let rows = data["results"].as_array().unwrap();
        assert_eq!(rows.len(), expected.len(), "{data}");
        for id in expected {
            assert!(
                rows.iter()
                    .any(|r| r["agent_session_uuid"] == id.to_string()),
                "{data}"
            );
        }
    }
    for route in ["turns", "operations"] {
        let resp = h
            .auth(
                h.client
                    .get(format!(
                        "{}/v1/{route}?agent_session_uuid={bot}&turn_id=10&operation_ord=0",
                        h.base
                    ))
                    .header("x-sulion-pty-id", me.to_string()),
            )
            .send()
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            reqwest::StatusCode::BAD_REQUEST,
            "unscoped {route}"
        );
        let ok = h
            .auth(
                h.client
                    .get(format!(
                        "{}/v1/{route}?agent_session_uuid={bot}&turn_id=10&operation_ord=0",
                        h.base
                    ))
                    .header("x-sulion-pty-id", them.to_string()),
            )
            .send()
            .await
            .unwrap();
        assert!(ok.status().is_success(), "{}", ok.text().await.unwrap());
    }
    for path in ["reindex", "index/reset"] {
        let result = h
            .auth(
                h.client
                    .post(format!("{}/v1/{path}", h.base))
                    .header("x-sulion-pty-id", me.to_string())
                    .header("x-sulion-tenant", "sulion")
                    .json(&serde_json::json!({"confirm":true})),
            )
            .send()
            .await
            .unwrap();
        assert_eq!(result.status(), reqwest::StatusCode::BAD_REQUEST);
        assert!(result.text().await.unwrap().contains("reads only"));
    }
    // A resume changes the current attachment only.
    sqlx::query("UPDATE claude_sessions SET pty_session_id=$1 WHERE session_uuid=$2")
        .bind(me)
        .bind(bot)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        sulion::tenant::resolve(&pool, None, Some(bot), None)
            .await
            .unwrap(),
        "sulion"
    );
    // A child and its parent may both precede the hook.
    let child = Uuid::new_v4();
    let parent = Uuid::new_v4();
    sqlx::query("INSERT INTO claude_sessions(session_uuid,parent_session_uuid,agent) VALUES($1,$2,'codex'),($2,NULL,'codex')").bind(child).bind(parent).execute(&pool).await.unwrap();
    assert!(sulion::tenant::resolve(&pool, None, Some(child), None)
        .await
        .is_err());
    sqlx::query("UPDATE claude_sessions SET pty_session_id=$1 WHERE session_uuid=$2")
        .bind(them)
        .bind(parent)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        sulion::tenant::resolve(&pool, None, Some(child), None)
            .await
            .unwrap(),
        "sulion"
    );
}
