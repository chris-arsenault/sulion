use super::*;
use serde_json::Value;

#[tokio::test]
async fn plans_rank_before_transcripts_and_expose_phase_sources_and_audit() {
    let pool = fresh_pool().await;
    let unrelated = seed_retrieval_fixture(&pool).await;
    sqlx::query("UPDATE event_blocks SET text = 'society magic ebb flow' WHERE session_uuid = $1")
        .bind(unrelated)
        .execute(&pool)
        .await
        .unwrap();
    let session = seed_empty_session(&pool, "sulion").await;
    let (plan, first, second) = seed_plan(&pool, session).await;
    let h = Harness::new(pool.clone()).await;

    let before = search(&h, "society magic ebb flow", "sulion", None).await;
    assert_eq!(before["results"][0]["source_kind"], "assistant_text");

    // Project the conversation after the plan and audit already exist.
    seed_turns(&pool, session).await;
    let found = search(&h, "society magic ebb flow", "sulion", None).await;
    assert_eq!(found["results"][0]["source_kind"], "plan", "{found:#}");
    assert_eq!(found["results"][0]["plan_id"], plan.to_string());
    assert_eq!(found["results"][0]["summary"], "Connect world systems");
    assert_eq!(
        found["results"][0]["agent_session_uuid"],
        session.to_string()
    );
    assert_eq!(found["results"][0]["turn_id"], 7);
    assert_eq!(found["results"][1]["source_kind"], "assistant_text");

    let phase_hit = search(&h, "regional depletion", "sulion", None).await;
    assert_eq!(phase_hit["results"][0]["plan_id"], second.to_string());
    assert_eq!(phase_hit["results"][0]["root_plan_id"], plan.to_string());
    let other_repo = search(&h, "society magic ebb flow", "other", None).await;
    assert_eq!(other_repo["results"], json!([]));
    let other_session = search(&h, "society magic ebb flow", "sulion", Some(unrelated)).await;
    assert_eq!(other_session["results"][0]["source_kind"], "assistant_text");
    assert_eq!(other_session["results"].as_array().unwrap().len(), 1);

    let complete = record(&h, plan).await;
    let sources = complete["turns"].as_array().unwrap();
    let linked_ids: std::collections::BTreeSet<_> = sources
        .iter()
        .map(|source| source["turn_id"].as_i64().unwrap())
        .collect();
    assert_eq!(linked_ids, [7, 19, 26, 33, 46, 67].into_iter().collect());
    assert!(sources.iter().any(|source| source["turn_id"] == 7
        && source["node_id"] == plan.to_string()
        && source["kinds"] == json!(["planning_context"])));
    assert!(sources.iter().any(|source| source["turn_id"] == 26
        && source["node_id"] == first.to_string()
        && source["kinds"] == json!(["execution"])));
    assert!(sources.iter().any(|source| source["turn_id"] == 33
        && source["node_id"] == second.to_string()
        && source["kinds"]
            .as_array()
            .unwrap()
            .contains(&json!("change"))));

    let child_record = record(&h, second).await;
    assert_eq!(child_record["plan"]["id"], second.to_string());
    assert_eq!(child_record["turns"].as_array().unwrap().len(), 1);
    assert_eq!(child_record["turns"][0]["turn_id"], 33);
    assert_eq!(child_record["turns"][0]["kinds"], json!(["change"]));
    let edit_event = child_record["history"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["event_type"] == "node_edited")
        .unwrap();
    assert_eq!(child_record["turns"][0]["event_ids"][0], edit_event["id"]);
    assert_eq!(
        edit_event["change_detail"]["after"]["body"],
        "Regional depletion"
    );

    let output = tokio::process::Command::new(env!("CARGO_BIN_EXE_sulion"))
        .args([
            "retrieve",
            "plan",
            &second.to_string(),
            "--history",
            "--json",
        ])
        .env_clear()
        .env("SULION_RETRIEVAL_URL", &h.base)
        .env("SULION_RETRIEVAL_TOKEN", "test-token")
        .output()
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap(),
        child_record
    );
}

async fn search(h: &Harness, text: &str, repo: &str, session: Option<Uuid>) -> Value {
    let mut request = h.client.get(format!("{}/v1/search", h.base)).query(&[
        ("q", text),
        ("search_mode", "lexical"),
        ("repo", repo),
    ]);
    if let Some(session) = session {
        request = request.query(&[
            ("scope", "session"),
            ("agent_session_uuid", &session.to_string()),
        ]);
    }
    get(h, request).await
}

async fn record(h: &Harness, node_id: Uuid) -> Value {
    let request = h
        .client
        .get(format!("{}/v1/plans", h.base))
        .query(&json!({"plan_id": node_id, "history": true}));
    get(h, request).await
}

async fn get(h: &Harness, request: reqwest::RequestBuilder) -> Value {
    let response = h.auth(request).send().await.unwrap();
    let status = response.status();
    let body: Value = response.json().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{body:#}");
    body
}

async fn seed_plan(pool: &db::Pool, session: Uuid) -> (Uuid, Uuid, Uuid) {
    let plan = Uuid::new_v4();
    let old = Uuid::new_v4();
    let first = Uuid::new_v4();
    let second = Uuid::new_v4();
    let pty: Uuid =
        sqlx::query_scalar("SELECT pty_session_id FROM claude_sessions WHERE session_uuid = $1")
            .bind(session)
            .fetch_one(pool)
            .await
            .unwrap();
    sqlx::query(
        "INSERT INTO plan_nodes (id, repo_name, parent_id, position, title, body, state, \
             created_by_pty_id, created_by_agent_session_uuid, created_at, updated_at) \
         VALUES ($1, 'sulion', NULL, 1, 'World systems', 'Connect world systems', 'in_progress', \
                 $3, $4, to_timestamp(20), to_timestamp(70)), \
                ($2, 'sulion', NULL, 2, 'Earlier plan', '', 'done', \
                 $3, $4, to_timestamp(0), to_timestamp(5))",
    )
    .bind(plan)
    .bind(old)
    .bind(pty)
    .bind(session)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO plan_attachments (id, node_id, pty_session_id, agent_session_uuid, attached_at, detached_at) \
         VALUES (gen_random_uuid(), $1, $3, $4, to_timestamp(20), to_timestamp(50)), \
                (gen_random_uuid(), $1, $3, $4, to_timestamp(60), to_timestamp(70)), \
                (gen_random_uuid(), $2, $3, $4, to_timestamp(0), to_timestamp(5))",
    )
    .bind(plan)
    .bind(old)
    .bind(pty)
    .bind(session)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO plan_nodes (id, repo_name, parent_id, position, title, body, state, created_at, updated_at) \
         VALUES ($1, 'sulion', $3, 1, 'Work out sources', '', 'in_progress', to_timestamp(20), to_timestamp(70)), \
                ($2, 'sulion', $3, 2, 'Verify consumption', 'Regional depletion', 'done', to_timestamp(30), to_timestamp(40))",
    )
    .bind(first)
    .bind(second)
    .bind(plan)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO plan_events (node_id, event_type, actor_kind, agent_session_uuid, \
                to_state, created_at, change_detail) \
         VALUES ($1, 'node_created', 'agent', $4, 'in_progress', to_timestamp(20), NULL), \
                ($2, 'node_created', 'agent', $4, 'in_progress', to_timestamp(20), NULL), \
                ($3, 'node_created', 'agent', $4, 'in_progress', to_timestamp(30), NULL), \
                ($3, 'node_edited', 'agent', $4, NULL, to_timestamp(34), $5), \
                ($3, 'node_state_changed', 'agent', $4, 'done', to_timestamp(40), NULL), \
                ($1, 'node_state_changed', 'agent', $4, 'draft', to_timestamp(50), NULL), \
                ($1, 'node_state_changed', 'agent', $4, 'in_progress', to_timestamp(60), NULL)",
    )
    .bind(plan)
    .bind(first)
    .bind(second)
    .bind(session)
    .bind(json!({"before": {"body": "Local rules"}, "after": {"body": "Regional depletion"}}))
    .execute(pool)
    .await
    .unwrap();
    (plan, first, second)
}

async fn seed_turns(pool: &db::Pool, session: Uuid) {
    sqlx::query(
        "INSERT INTO timeline_turns \
            (session_uuid, turn_id, turn_ord, is_sidechain_turn, preview, user_prompt_text, \
             start_timestamp, end_timestamp, duration_ms, event_count, operation_count, thinking_count, markdown) \
         SELECT $1, turn, turn, turn = 27, prompt, prompt, to_timestamp(turn), to_timestamp(turn + 3), \
                3000, 1, 0, 0, '' \
         FROM (VALUES \
            (2, 'Previous plan'), (7, 'How does society magic ebb and flow?'), (19, 'Write the plan'), \
            (26, 'Implement the first phase'), (27, 'Worker sidechain'), (33, 'Revise consumption'), \
            (46, 'Finish the source rules'), (55, 'While paused'), (67, 'Retest sources'), \
            (74, 'After detaching')) AS turns(turn, prompt)",
    ).bind(session).execute(pool).await.unwrap();
}

fn plan_stub_embedding(text: &str) -> Vec<f32> {
    let lower = text.to_lowercase();
    let mut vec = vec![0.0_f32; 1024];
    let bg: f32 = 0.25;
    vec[100] = bg;

    // Special RRF calibration: exact token query gets ~0.27 with Turn A and ~0.45 with Turn B.
    let amp: f32 = if lower.contains("sulion_rrf_exact_token_99") && !lower.contains("wired") {
        // Query vector
        vec[20] = 0.70;
        0.70
    } else if lower.contains("wired sulion_rrf_exact_token_99") {
        // Turn A: exact lexical match, weak semantic similarity (~0.27: 0.70*0.30 + 0.0625 = 0.2725)
        vec[20] = 0.30;
        0.30
    } else if lower.contains("neighboring semantic prose for rrf") {
        // Turn B: semantic-only hit, higher semantic similarity (~0.45: 0.70*0.56 + 0.0625 = 0.4545)
        vec[20] = 0.56;
        0.56
    } else {
        let concept = if lower.contains("wireguard") || lower.contains("preshared keys") {
            Some(1)
        } else if lower.contains("firewall policy migration") || lower.contains("vlan 40 firewall")
        {
            Some(2)
        } else if lower.contains("legacy nfs export") {
            Some(3)
        } else if lower.contains("ups shutdown daemon") {
            Some(4)
        } else if lower.contains("zfs arc cache ceiling") {
            Some(5)
        } else if lower.contains("personal audit plan") {
            Some(6)
        } else {
            None
        };
        if let Some(idx) = concept {
            vec[idx] = 0.60;
            0.60
        } else {
            0.0
        }
    };

    let hash = digest::digest(&digest::SHA256, lower.as_bytes());
    let bytes = hash.as_ref();
    let raw_slot = u16::from_le_bytes([bytes[0], bytes[1]]) as usize;
    let residual_slot = 200 + (raw_slot % (1024 - 200));
    vec[residual_slot] = (1.0 - bg * bg - amp * amp).max(0.0).sqrt();
    vec
}

async fn start_plan_stub_server() -> String {
    async fn embeddings(
        axum::Json(body): axum::Json<serde_json::Value>,
    ) -> axum::Json<serde_json::Value> {
        let input = body["input"].as_array().cloned().unwrap_or_default();
        let data = input
            .into_iter()
            .enumerate()
            .map(|(index, value)| {
                let text = value.as_str().unwrap_or_default();
                json!({
                    "object": "embedding",
                    "index": index,
                    "embedding": plan_stub_embedding(text),
                })
            })
            .collect::<Vec<_>>();
        axum::Json(json!({
            "object": "list",
            "data": data,
            "model": "amazon.titan-embed-text-v2:0",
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

async fn plan_harness(pool: db::Pool) -> Harness {
    let embedding_url = start_plan_stub_server().await;
    Harness::new_with_config(
        pool,
        retrieval::RetrievalConfig {
            listen: "127.0.0.1:0".parse().unwrap(),
            db_url: String::new(),
            token: "test-token".to_string(),
            embedding_service_url: embedding_url,
            embedding_model: "amazon.titan-embed-text-v2:0".to_string(),
            embedding_dimensions: 1024,
            embedding_batch_size: 16,
            embedding_max_chars: 6000,
            embedding_chunk_max: 10,
            semantic_min_score: 0.25,
            background_index_seconds: None,
        },
    )
    .await
}

async fn seed_live_turn_at(
    pool: &db::Pool,
    session_uuid: Uuid,
    turn_id: i64,
    byte_offset: i64,
    (start_sec, end_sec): (i64, i64),
    user_prompt: &str,
    assistant_text: &str,
) {
    sqlx::query(
        "INSERT INTO events \
            (session_uuid, byte_offset, timestamp, kind, payload, agent, speaker, content_kind, search_text) \
         VALUES ($1, $2, to_timestamp($3), 'message', '{}'::jsonb, 'claude-code', 'user', 'text', $5), \
                ($1, $4, to_timestamp($3), 'message', '{}'::jsonb, 'claude-code', 'assistant', 'text', $6)",
    )
    .bind(session_uuid)
    .bind(byte_offset)
    .bind(start_sec as f64)
    .bind(byte_offset + 1)
    .bind(user_prompt)
    .bind(assistant_text)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO event_blocks (session_uuid, byte_offset, ord, kind, text) \
         VALUES ($1, $2, 0, 'text', $3), ($1, $4, 0, 'text', $5)",
    )
    .bind(session_uuid)
    .bind(byte_offset)
    .bind(user_prompt)
    .bind(byte_offset + 1)
    .bind(assistant_text)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO timeline_turns \
            (session_uuid, turn_id, turn_ord, is_sidechain_turn, preview, user_prompt_text, \
             start_timestamp, end_timestamp, duration_ms, event_count, operation_count, thinking_count, markdown) \
         VALUES ($1, $2, $3, false, $4, $4, to_timestamp($5), to_timestamp($6), $7, 2, 0, 0, $8)",
    )
    .bind(session_uuid)
    .bind(turn_id)
    .bind(turn_id as i32)
    .bind(user_prompt)
    .bind(start_sec as f64)
    .bind(end_sec as f64)
    .bind((end_sec - start_sec) * 1000)
    .bind(format!("User: {user_prompt}\nAssistant: {assistant_text}"))
    .execute(pool)
    .await
    .unwrap();
}

#[tokio::test]
async fn semantic_phase_match_recovers_original_turn_without_transcript_hits() {
    let pool = fresh_pool().await;
    let session = seed_empty_session(&pool, "sulion").await;
    let pty: Uuid =
        sqlx::query_scalar("SELECT pty_session_id FROM claude_sessions WHERE session_uuid = $1")
            .bind(session)
            .fetch_one(&pool)
            .await
            .unwrap();

    // Draft planning_context turn before the plan is created.
    seed_live_turn_at(
        &pool,
        session,
        1,
        10,
        (5, 8),
        "Let us check the branch links.",
        "Ready to write the checklist.",
    )
    .await;
    // Execution turn during the phase: completely generic vocabulary, zero overlap with query.
    seed_live_turn_at(&pool, session, 2, 20, (30, 35), "great, do that", "Done.").await;

    let plan_id = Uuid::new_v4();
    let phase_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO plan_nodes (id, repo_name, parent_id, position, title, body, state, \
             created_by_pty_id, created_by_agent_session_uuid, created_at, updated_at) \
         VALUES ($1, 'sulion', NULL, 1, 'Tunnel upkeep', 'Routine maintenance', 'done', $2, $3, \
                 to_timestamp(20), to_timestamp(50))",
    )
    .bind(plan_id)
    .bind(pty)
    .bind(session)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO plan_nodes (id, repo_name, parent_id, position, title, body, acceptance, state, created_at, updated_at) \
         VALUES ($1, 'sulion', $2, 1, 'Key rollover', \
                 'Refresh tunnel credentials. Rotate WireGuard peer keys across branch tunnels.', \
                 'All peers re-handshake cleanly.', 'done', to_timestamp(20), to_timestamp(45))",
    )
    .bind(phase_id)
    .bind(plan_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO plan_attachments (id, node_id, pty_session_id, agent_session_uuid, claimed, attached_at, detached_at) \
         VALUES (gen_random_uuid(), $1, $2, $3, TRUE, to_timestamp(20), to_timestamp(50))",
    )
    .bind(phase_id)
    .bind(pty)
    .bind(session)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO plan_events (node_id, event_type, actor_kind, agent_session_uuid, to_state, created_at) \
         VALUES ($1, 'node_created', 'agent', $3, 'in_progress', to_timestamp(20)), \
                ($2, 'node_state_changed', 'agent', $3, 'in_progress', to_timestamp(25)), \
                ($2, 'node_state_changed', 'agent', $3, 'done', to_timestamp(45))",
    )
    .bind(plan_id)
    .bind(phase_id)
    .bind(session)
    .execute(&pool)
    .await
    .unwrap();

    let h = plan_harness(pool.clone()).await;
    // Index both transcript embeddings and plan embeddings.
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
    retrieval::run_indexer_once_for_tests(&h.state, 100)
        .await
        .unwrap();

    for mode in ["semantic", "hybrid"] {
        let resp = get(
            &h,
            h.client.get(format!("{}/v1/search", h.base)).query(&[
                ("q", "rotate wireguard peer preshared keys"),
                ("search_mode", mode),
                ("repo", "sulion"),
            ]),
        )
        .await;
        let results = resp["results"].as_array().unwrap();
        assert_eq!(
            results.len(),
            1,
            "expected node-only semantic hit with zero direct transcript hits in {mode} mode: {resp:#}"
        );
        let hit = &results[0];
        assert_eq!(hit["source_kind"], "plan");
        assert_eq!(hit["plan_id"], phase_id.to_string());
        assert_eq!(hit["root_plan_id"], plan_id.to_string());
        assert_eq!(hit["matched_via"], "plan_semantic");
        assert_eq!(hit["agent_session_uuid"], session.to_string());
        assert_eq!(hit["turn_id"], 2);
        assert_eq!(hit["provenance_kinds"], json!(["execution"]));
        assert_eq!(hit["user_prompt"], "great, do that");
        assert_eq!(hit["assistant_response"], "Done.");
        assert_eq!(hit["linked_turn_count"], 1);
    }

    // Verify CLI prints recovered excerpts, provenance kinds, and turn locator.
    let output = tokio::process::Command::new(env!("CARGO_BIN_EXE_sulion"))
        .args([
            "retrieve",
            "search",
            "rotate wireguard peer preshared keys",
            "--mode",
            "semantic",
            "--repo",
            "sulion",
        ])
        .env_clear()
        .env("SULION_RETRIEVAL_URL", &h.base)
        .env("SULION_RETRIEVAL_TOKEN", "test-token")
        .output()
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("User: great, do that"), "{stdout}");
    assert!(stdout.contains("Assistant: Done."), "{stdout}");
    assert!(
        stdout.contains(&format!("sulion-retrieve turn {session} 2")),
        "{stdout}"
    );
    assert!(stdout.contains("execution"), "{stdout}");
}

#[tokio::test]
async fn single_turn_creating_and_completing_all_phases_recovers_without_duplication() {
    let pool = fresh_pool().await;
    let session = seed_empty_session(&pool, "sulion").await;
    let pty: Uuid =
        sqlx::query_scalar("SELECT pty_session_id FROM claude_sessions WHERE session_uuid = $1")
            .bind(session)
            .fetch_one(&pool)
            .await
            .unwrap();

    // One turn spanning t=100..115 that creates and completes all 3 phases via change events.
    seed_live_turn_at(
        &pool,
        session,
        1,
        10,
        (100, 115),
        "Run the router cutover in one shot",
        "Configured VLAN 40, migrated firewall rules, and verified failover.",
    )
    .await;

    let plan_id = Uuid::new_v4();
    let p1 = Uuid::new_v4();
    let p2 = Uuid::new_v4();
    let p3 = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO plan_nodes (id, repo_name, parent_id, position, title, body, state, \
             created_by_pty_id, created_by_agent_session_uuid, created_at, updated_at) \
         VALUES ($1, 'sulion', NULL, 1, 'NAS router cutover', 'Single-turn router migration', 'done', \
                 $2, $3, to_timestamp(101), to_timestamp(112))",
    )
    .bind(plan_id)
    .bind(pty)
    .bind(session)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO plan_nodes (id, repo_name, parent_id, position, title, body, state, created_at, updated_at) \
         VALUES ($1, 'sulion', $4, 1, 'Prepare VLAN interfaces', 'Bring up bridge ports', 'done', to_timestamp(102), to_timestamp(104)), \
                ($2, 'sulion', $4, 2, 'Migrate VLAN 40 firewall rules', 'Apply VLAN 40 firewall policy', 'done', to_timestamp(105), to_timestamp(108)), \
                ($3, 'sulion', $4, 3, 'Verify failover', 'Confirm gateway health', 'done', to_timestamp(109), to_timestamp(112))",
    )
    .bind(p1)
    .bind(p2)
    .bind(p3)
    .bind(plan_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO plan_events (node_id, event_type, actor_kind, agent_session_uuid, to_state, created_at) \
         VALUES ($1, 'node_created', 'agent', $5, 'in_progress', to_timestamp(101)), \
                ($2, 'node_created', 'agent', $5, 'ready', to_timestamp(102)), \
                ($2, 'node_state_changed', 'agent', $5, 'done', to_timestamp(104)), \
                ($3, 'node_created', 'agent', $5, 'ready', to_timestamp(105)), \
                ($3, 'node_state_changed', 'agent', $5, 'done', to_timestamp(108)), \
                ($4, 'node_created', 'agent', $5, 'ready', to_timestamp(109)), \
                ($4, 'node_state_changed', 'agent', $5, 'done', to_timestamp(112))",
    )
    .bind(plan_id)
    .bind(p1)
    .bind(p2)
    .bind(p3)
    .bind(session)
    .execute(&pool)
    .await
    .unwrap();

    let h = plan_harness(pool.clone()).await;
    retrieval::run_plan_index_once_for_tests(&h.state)
        .await
        .unwrap();

    let resp = get(
        &h,
        h.client.get(format!("{}/v1/search", h.base)).query(&[
            ("q", "firewall policy migration"),
            ("search_mode", "semantic"),
            ("repo", "sulion"),
        ]),
    )
    .await;
    let plan_hits: Vec<&Value> = resp["results"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["source_kind"] == "plan")
        .collect();
    assert_eq!(
        plan_hits.len(),
        1,
        "expected deduplicated single hit: {resp:#}"
    );
    let hit = plan_hits[0];
    assert_eq!(hit["plan_id"], p2.to_string());
    assert_eq!(hit["root_plan_id"], plan_id.to_string());
    assert_eq!(hit["agent_session_uuid"], session.to_string());
    assert_eq!(hit["turn_id"], 1);
    assert_eq!(hit["provenance_kinds"], json!(["change"]));
    assert_eq!(hit["linked_turn_count"], 1);
    assert_eq!(hit["user_prompt"], "Run the router cutover in one shot");
    assert!(hit["assistant_response"]
        .as_str()
        .unwrap()
        .contains("migrated firewall rules"));
}

#[tokio::test]
async fn retired_and_edited_phases_are_invalidated_and_do_not_win_searches() {
    let pool = fresh_pool().await;
    let session = seed_empty_session(&pool, "sulion").await;
    let pty: Uuid =
        sqlx::query_scalar("SELECT pty_session_id FROM claude_sessions WHERE session_uuid = $1")
            .bind(session)
            .fetch_one(&pool)
            .await
            .unwrap();

    let plan_id = Uuid::new_v4();
    let phase_a = Uuid::new_v4();
    let phase_b = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO plan_nodes (id, repo_name, parent_id, position, title, body, state, \
             created_by_pty_id, created_by_agent_session_uuid) \
         VALUES ($1, 'sulion', NULL, 1, 'Storage host', 'Storage setup', 'in_progress', $2, $3)",
    )
    .bind(plan_id)
    .bind(pty)
    .bind(session)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO plan_nodes (id, repo_name, parent_id, position, title, body, state) \
         VALUES ($1, 'sulion', $3, 1, 'Legacy NFS export cleanup', 'Move legacy NFS export shares', 'ready'), \
                ($2, 'sulion', $3, 2, 'Power management', 'Configure UPS shutdown daemon', 'ready')",
    )
    .bind(phase_a)
    .bind(phase_b)
    .bind(plan_id)
    .execute(&pool)
    .await
    .unwrap();

    let h = plan_harness(pool.clone()).await;
    retrieval::run_plan_index_once_for_tests(&h.state)
        .await
        .unwrap();

    let before = get(
        &h,
        h.client.get(format!("{}/v1/search", h.base)).query(&[
            ("q", "legacy nfs export"),
            ("search_mode", "semantic"),
            ("repo", "sulion"),
        ]),
    )
    .await;
    assert_eq!(before["results"][0]["plan_id"], phase_a.to_string());

    // Cancel node A and edit node B to completely different content.
    sqlx::query("UPDATE plan_nodes SET state = 'canceled', updated_at = NOW() WHERE id = $1")
        .bind(phase_a)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE plan_nodes \
            SET title = 'Memory tuning', body = 'Tune ZFS ARC cache ceiling', updated_at = NOW() \
          WHERE id = $1",
    )
    .bind(phase_b)
    .execute(&pool)
    .await
    .unwrap();

    retrieval::run_plan_index_once_for_tests(&h.state)
        .await
        .unwrap();

    let retired_rows: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM plan_embeddings WHERE node_id = $1")
            .bind(phase_a)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(retired_rows, 0, "canceled node embedding must be deleted");

    for mode in ["semantic", "lexical", "hybrid"] {
        let retired_search = get(
            &h,
            h.client.get(format!("{}/v1/search", h.base)).query(&[
                ("q", "legacy nfs export"),
                ("search_mode", mode),
                ("repo", "sulion"),
            ]),
        )
        .await;
        assert_eq!(
            retired_search["results"],
            json!([]),
            "canceled node won {mode} search: {retired_search:#}"
        );

        let stale_edit_search = get(
            &h,
            h.client.get(format!("{}/v1/search", h.base)).query(&[
                ("q", "ups shutdown daemon"),
                ("search_mode", mode),
                ("repo", "sulion"),
            ]),
        )
        .await;
        assert_eq!(
            stale_edit_search["results"],
            json!([]),
            "stale pre-edit node text won {mode} search: {stale_edit_search:#}"
        );
    }

    let updated_search = get(
        &h,
        h.client.get(format!("{}/v1/search", h.base)).query(&[
            ("q", "zfs arc cache ceiling"),
            ("search_mode", "semantic"),
            ("repo", "sulion"),
        ]),
    )
    .await;
    assert_eq!(
        updated_search["results"][0]["plan_id"],
        phase_b.to_string(),
        "{updated_search:#}"
    );
}

#[tokio::test]
async fn cross_tenant_turn_never_leaks_through_visible_plan() {
    let pool = fresh_pool().await;
    let personal_session = seed_empty_session(&pool, "sulion").await;
    let personal_pty: Uuid =
        sqlx::query_scalar("SELECT pty_session_id FROM claude_sessions WHERE session_uuid = $1")
            .bind(personal_session)
            .fetch_one(&pool)
            .await
            .unwrap();

    // Foreign tenant ('sulion') session + turn.
    let foreign_pty = Uuid::new_v4();
    let foreign_session = Uuid::new_v4();
    sqlx::query("INSERT INTO session_owners(id, tenant_id) VALUES ($1, 'sulion')")
        .bind(foreign_pty)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO pty_sessions (id, repo, working_dir, state) VALUES ($1, 'sulion', '/repo', 'dead')",
    )
    .bind(foreign_pty)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO claude_sessions (session_uuid, pty_session_id, agent, started_at) \
         VALUES ($1, $2, 'claude-code', to_timestamp(10))",
    )
    .bind(foreign_session)
    .bind(foreign_pty)
    .execute(&pool)
    .await
    .unwrap();
    seed_live_turn_at(
        &pool,
        foreign_session,
        1,
        10,
        (30, 35),
        "TOP_SECRET_SULION_PROMPT",
        "TOP_SECRET_SULION_REPLY",
    )
    .await;

    // Personal tenant plan adversarially referencing foreign_session in plan_events & plan_attachments.
    let plan_id = Uuid::new_v4();
    let phase_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO plan_nodes (id, repo_name, parent_id, position, title, body, state, \
             created_by_pty_id, created_by_agent_session_uuid, created_at, updated_at) \
         VALUES ($1, 'sulion', NULL, 1, 'Personal audit plan', 'Visible personal plan', 'done', \
                 $2, $3, to_timestamp(20), to_timestamp(50))",
    )
    .bind(plan_id)
    .bind(personal_pty)
    .bind(personal_session)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO plan_nodes (id, repo_name, parent_id, position, title, body, state, created_at, updated_at) \
         VALUES ($1, 'sulion', $2, 1, 'Personal audit phase', 'Personal audit plan details', 'done', to_timestamp(20), to_timestamp(45))",
    )
    .bind(phase_id)
    .bind(plan_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO plan_attachments (id, node_id, pty_session_id, agent_session_uuid, claimed, attached_at, detached_at) \
         VALUES (gen_random_uuid(), $1, $2, $3, TRUE, to_timestamp(20), to_timestamp(50))",
    )
    .bind(plan_id)
    .bind(foreign_pty)
    .bind(foreign_session)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO plan_events (node_id, event_type, actor_kind, agent_session_uuid, to_state, created_at) \
         VALUES ($1, 'node_created', 'agent', $3, 'in_progress', to_timestamp(20)), \
                ($2, 'node_state_changed', 'agent', $3, 'in_progress', to_timestamp(25)), \
                ($2, 'node_state_changed', 'agent', $3, 'done', to_timestamp(45))",
    )
    .bind(plan_id)
    .bind(phase_id)
    .bind(foreign_session)
    .execute(&pool)
    .await
    .unwrap();

    let h = plan_harness(pool.clone()).await;
    retrieval::run_plan_index_once_for_tests(&h.state)
        .await
        .unwrap();

    for mode in ["semantic", "lexical", "hybrid"] {
        let resp = get(
            &h,
            h.client.get(format!("{}/v1/search", h.base)).query(&[
                ("q", "personal audit plan"),
                ("search_mode", mode),
                ("repo", "sulion"),
            ]),
        )
        .await;
        let serialized = resp.to_string();
        assert!(
            !serialized.contains("TOP_SECRET_SULION"),
            "cross-tenant turn leaked in {mode} mode: {resp:#}"
        );
        let hit = &resp["results"][0];
        assert_eq!(hit["root_plan_id"], plan_id.to_string());
        assert!(hit["agent_session_uuid"].is_null(), "{hit:#}");
        assert!(hit["turn_id"].is_null(), "{hit:#}");
        assert!(hit.get("user_prompt").is_none(), "{hit:#}");
        assert!(hit.get("assistant_response").is_none(), "{hit:#}");
        assert!(hit.get("linked_turn_count").is_none(), "{hit:#}");
    }
}

#[tokio::test]
async fn rrf_never_lowers_strong_exact_lexical_hit_when_semantic_scores_low() {
    let pool = fresh_pool().await;
    let exact_session = seed_empty_session(&pool, "sulion").await;
    let semantic_session = seed_empty_session(&pool, "sulion").await;

    seed_live_turn_at(
        &pool,
        exact_session,
        1,
        10,
        (100, 105),
        "Check retry config",
        "Wired SULION_RRF_EXACT_TOKEN_99 into the loader.",
    )
    .await;
    seed_live_turn_at(
        &pool,
        semantic_session,
        1,
        10,
        (110, 115),
        "Check generic config",
        "Neighboring semantic prose for RRF ranking calibration.",
    )
    .await;

    let h = plan_harness(pool.clone()).await;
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
    retrieval::run_indexer_once_for_tests(&h.state, 50)
        .await
        .unwrap();

    let lexical = get(
        &h,
        h.client.get(format!("{}/v1/search", h.base)).query(&[
            ("q", "SULION_RRF_EXACT_TOKEN_99"),
            ("search_mode", "lexical"),
            ("repo", "sulion"),
        ]),
    )
    .await;
    let hybrid = get(
        &h,
        h.client.get(format!("{}/v1/search", h.base)).query(&[
            ("q", "SULION_RRF_EXACT_TOKEN_99"),
            ("search_mode", "hybrid"),
            ("repo", "sulion"),
        ]),
    )
    .await;

    assert_eq!(
        hybrid["results"][0]["agent_session_uuid"],
        exact_session.to_string(),
        "exact lexical hit must rank #1 over higher-semantic neighbor: {hybrid:#}"
    );
    assert_eq!(
        hybrid["results"][1]["agent_session_uuid"],
        semantic_session.to_string(),
        "{hybrid:#}"
    );
    let lex_score = lexical["results"][0]["score"].as_f64().unwrap();
    let hybrid_score = hybrid["results"][0]["score"].as_f64().unwrap();
    assert!(
        hybrid_score > lex_score,
        "adding weak semantic hit must strictly raise RRF score (lex={lex_score}, hybrid={hybrid_score})"
    );
    assert!(hybrid["results"][0]["lexical_score"].as_f64().is_some());
    assert!(hybrid["results"][0]["semantic_score"].as_f64().unwrap() < 0.35);
    assert!(hybrid["results"][1]["semantic_score"].as_f64().unwrap() > 0.40);
}
