use super::*;
use chrono::Duration as ChronoDuration;

/// Deterministic 1024-dim semantic stub calibrated to Titan V2's cosine range:
/// matching concept pairs score ~0.42 (inside ~0.30..0.50, clearing the 0.25
/// floor while staying below the old 0.50 floor), and non-matching pairs score
/// ~0.06 (<0.15).
fn titan_v2_stub_embedding(text: &str) -> Vec<f32> {
    let lower = text.to_lowercase();
    let concept = if lower.contains("backup schedule")
        || lower.contains("sunday nights")
        || lower.contains("weekly backup timing")
    {
        Some(0)
    } else if lower.contains("s3 retention") || lower.contains("widget-alpha") {
        Some(1)
    } else if lower.contains("terraform state mv") || lower.contains("relocate terraform resources")
    {
        Some(2)
    } else if lower.contains("thundering herd")
        || lower.contains("singleflight")
        || lower.contains("deduplicate concurrent credential refresh")
    {
        Some(3)
    } else if lower.contains("sulion_embed_retry_budget_v2") {
        Some(4)
    } else if lower.contains("kafka consumer group lag")
        || lower.contains("5000 messages")
        || lower.contains("pagerduty")
        || lower.contains("billing worker queue backlog alerting")
    {
        Some(5)
    } else if lower.contains("reversed the caching choice")
        || lower.contains("postgres advisory locks")
        || lower.contains("final decision on caching storage")
    {
        Some(6)
    } else if lower.contains("initially chose sqlite") {
        Some(7)
    } else if lower.contains("egress allowlist")
        || lower.contains("kubernetes worker subnets")
        || lower.contains("restrict outbound worker cluster traffic")
    {
        Some(8)
    } else {
        None
    };

    let mut vec = vec![0.0_f32; 1024];
    // Small shared background component (0.25^2 = 0.0625 < 0.15 on misses).
    let bg: f32 = 0.25;
    vec[100] = bg;

    // Concept component (0.60^2 + 0.25^2 = 0.4225 on paraphrase hits).
    let concept_amp: f32 = if let Some(idx) = concept {
        vec[idx] = 0.60;
        0.60
    } else {
        0.0
    };

    // Unique orthogonal residual slot in 200..1024 so distinct texts only
    // share the background and concept subspaces.
    let hash = digest::digest(&digest::SHA256, lower.as_bytes());
    let bytes = hash.as_ref();
    let raw_slot = u16::from_le_bytes([bytes[0], bytes[1]]) as usize;
    let residual_slot = 200 + (raw_slot % (1024 - 200));
    let rem = (1.0 - bg * bg - concept_amp * concept_amp).max(0.0).sqrt();
    vec[residual_slot] = rem;
    vec
}

async fn start_titan_v2_stub_server() -> String {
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
                    "embedding": titan_v2_stub_embedding(text),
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

async fn seed_session_shell(pool: &db::Pool, repo: &str, purged: bool) -> Uuid {
    let pty_id = Uuid::new_v4();
    let session_uuid = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query("INSERT INTO session_owners(id, tenant_id) VALUES ($1, 'personal')")
        .bind(pty_id)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO pty_sessions (id, repo, working_dir, state) VALUES ($1, $2, '/repo', 'dead')",
    )
    .bind(pty_id)
    .bind(repo)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO claude_sessions (session_uuid, pty_session_id, agent, started_at, purged_at) \
         VALUES ($1, $2, 'claude-code', $3, $4)",
    )
    .bind(session_uuid)
    .bind(pty_id)
    .bind(now)
    .bind(purged.then_some(now))
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO agent_session_metadata (session_uuid, agent, model, cwd) \
         VALUES ($1, 'claude-code', 'claude-opus-4-6', $2)",
    )
    .bind(session_uuid)
    .bind(format!("/home/sulion/repos/{repo}"))
    .execute(pool)
    .await
    .unwrap();
    session_uuid
}

async fn seed_live_turn(
    pool: &db::Pool,
    session_uuid: Uuid,
    turn_id: i64,
    byte_offset: i64,
    timestamp: chrono::DateTime<Utc>,
    user_prompt: &str,
    assistant_text: &str,
) {
    sqlx::query(
        "INSERT INTO events \
            (session_uuid, byte_offset, timestamp, kind, payload, agent, speaker, content_kind, search_text) \
         VALUES ($1, $2, $3, 'message', '{}'::jsonb, 'claude-code', 'user', 'text', $4), \
                ($1, $5, $3, 'message', '{}'::jsonb, 'claude-code', 'assistant', 'text', $6)",
    )
    .bind(session_uuid)
    .bind(byte_offset)
    .bind(timestamp)
    .bind(user_prompt)
    .bind(byte_offset + 1)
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
            (session_uuid, turn_id, turn_ord, preview, user_prompt_text, start_timestamp, end_timestamp, \
             duration_ms, event_count, operation_count, thinking_count, has_errors, markdown) \
         VALUES ($1, $2, $3, $4, $5, $6, $6, 0, 2, 0, 0, false, $7)",
    )
    .bind(session_uuid)
    .bind(turn_id)
    .bind((turn_id - 1) as i32)
    .bind(user_prompt)
    .bind(user_prompt)
    .bind(timestamp)
    .bind(format!("User: {user_prompt}\nAssistant: {assistant_text}"))
    .execute(pool)
    .await
    .unwrap();
}

#[tokio::test]
async fn titan_v2_phase1_regression_harness() {
    let Some(_) = test_db_url() else {
        eprintln!("skipping: SULION_TEST_DB not set");
        return;
    };
    let pool = fresh_pool().await;
    let embedding_url = start_titan_v2_stub_server().await;
    let h = Harness::new_with_config(
        pool.clone(),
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
    .await;

    let base_time = Utc::now() - ChronoDuration::hours(6);

    // 1. Archived session with user_prompt_text distinct from assistant markdown.
    let archived_session = seed_session_shell(&pool, "sulion", true).await;
    sqlx::query(
        "INSERT INTO timeline_turns \
            (session_uuid, turn_id, turn_ord, preview, user_prompt_text, start_timestamp, end_timestamp, \
             duration_ms, event_count, operation_count, thinking_count, has_errors, markdown) \
         VALUES ($1, 1, 0, 'backup timing', \
                 'Can we switch the backup schedule to Sunday nights?', \
                 $2, $2, 0, 2, 0, 0, false, \
                 'Assistant: Adjusted cron and verified S3 retention for widget-alpha.')",
    )
    .bind(archived_session)
    .bind(base_time)
    .execute(&pool)
    .await
    .unwrap();

    // 2. Complex tooling/command discovery where prose does NOT echo the command.
    let tooling_session = seed_session_shell(&pool, "sulion", false).await;
    seed_live_turn(
        &pool,
        tooling_session,
        1,
        10,
        base_time + ChronoDuration::minutes(10),
        "Reorganize the infrastructure modules and run the suite.",
        "Cleaned up the module layout and verified everything passes.",
    )
    .await;
    sqlx::query(
        "INSERT INTO timeline_operations \
            (session_uuid, turn_id, operation_ord, pair_id, name, operation_type, operation_category, \
             input, result_content, result_payload, result_is_error, is_error, is_pending) \
         VALUES ($1, 1, 0, 'op-tf', 'exec_command', 'exec_command', 'utility', \
                 $2, 'Successfully moved 1 object(s).', '{}'::jsonb, false, false, false)",
    )
    .bind(tooling_session)
    .bind(json!({
        "cmd": "/bin/bash -lc 'rg old_module infra && terraform state mv module.legacy module.v2 && npx vitest run'"
    }))
    .execute(&pool)
    .await
    .unwrap();

    // 3. Unplanned paraphrase session.
    let paraphrase_session = seed_session_shell(&pool, "sulion", false).await;
    seed_live_turn(
        &pool,
        paraphrase_session,
        1,
        10,
        base_time + ChronoDuration::minutes(20),
        "Fix the token refresh race.",
        "Prevented the thundering herd during OAuth token refresh by introducing a singleflight barrier.",
    )
    .await;

    // 4. Exact identifier session.
    let identifier_session = seed_session_shell(&pool, "sulion", false).await;
    seed_live_turn(
        &pool,
        identifier_session,
        1,
        10,
        base_time + ChronoDuration::minutes(30),
        "Document the retry knob.",
        "Wired SULION_EMBED_RETRY_BUDGET_V2 into the worker configuration loader.",
    )
    .await;

    // 5. Multi-turn setup session.
    let multi_turn_session = seed_session_shell(&pool, "sulion", false).await;
    seed_live_turn(
        &pool,
        multi_turn_session,
        1,
        10,
        base_time + ChronoDuration::minutes(40),
        "Let's set up alerting for the billing worker.",
        "Configuring Kafka consumer group lag alerts for the billing worker.",
    )
    .await;
    seed_live_turn(
        &pool,
        multi_turn_session,
        2,
        20,
        base_time + ChronoDuration::minutes(45),
        "Pick a safe threshold and wire notifications.",
        "Set the threshold to 5000 messages and wired PagerDuty routing.",
    )
    .await;

    // 6. Changed decision session (earlier turn vs newer revised decision).
    let decision_session = seed_session_shell(&pool, "sulion", false).await;
    seed_live_turn(
        &pool,
        decision_session,
        1,
        10,
        base_time + ChronoDuration::minutes(50),
        "How should we store ephemeral locks?",
        "We initially chose SQLite for local caching and coordination.",
    )
    .await;
    seed_live_turn(
        &pool,
        decision_session,
        2,
        20,
        base_time + ChronoDuration::minutes(55),
        "Revisit the caching storage choice after the concurrency review.",
        "We reversed the caching choice and moved from SQLite to Postgres advisory locks.",
    )
    .await;

    // 7. Plan-bridged paraphrase session: generic transcript text, rich authored phase.
    let plan_bridged_session = seed_session_shell(&pool, "sulion", false).await;
    let plan_bridged_pty: Uuid =
        sqlx::query_scalar("SELECT pty_session_id FROM claude_sessions WHERE session_uuid = $1")
            .bind(plan_bridged_session)
            .fetch_one(&pool)
            .await
            .unwrap();
    let bridged_t0 = base_time + ChronoDuration::minutes(60);
    let bridged_turn_time = base_time + ChronoDuration::minutes(65);
    let bridged_t_end = base_time + ChronoDuration::minutes(70);
    seed_live_turn(
        &pool,
        plan_bridged_session,
        1,
        10,
        bridged_turn_time,
        "Sounds good, apply those firewall settings.",
        "Applied and verified.",
    )
    .await;
    let bridged_plan_id = Uuid::new_v4();
    let bridged_phase_id = Uuid::new_v4();
    let bridged_authoring = json!({
        "technical_details": "Cluster network hardening.",
        "entries": [],
        "phases": {
            bridged_phase_id.to_string(): {
                "implementation": "Enforce egress allowlist on Kubernetes worker subnets.",
                "acceptance": "Only approved upstream endpoints are reachable.",
                "basis": [],
                "depends_on": [],
                "evidence": [],
                "successors": []
            }
        }
    });
    sqlx::query(
        "INSERT INTO plans (id, root_plan_id, repo_name, title, summary, authoring, \
             created_by_pty_id, created_by_agent_session_uuid, created_at, updated_at) \
         VALUES ($1, $1, 'sulion', 'Cluster hardening', 'Network controls', $2, $3, $4, $5, $6)",
    )
    .bind(bridged_plan_id)
    .bind(bridged_authoring)
    .bind(plan_bridged_pty)
    .bind(plan_bridged_session)
    .bind(bridged_t0)
    .bind(bridged_t_end)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO plan_phases (id, plan_id, position, title, description, status, created_at, updated_at) \
         VALUES ($1, $2, 1, 'Worker network policy', 'Lock down cluster routing', 'completed', $3, $4)",
    )
    .bind(bridged_phase_id)
    .bind(bridged_plan_id)
    .bind(bridged_t0)
    .bind(bridged_t_end)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO plan_attachments (id, plan_id, pty_session_id, agent_session_uuid, attached_at, detached_at) \
         VALUES (gen_random_uuid(), $1, $2, $3, $4, $5)",
    )
    .bind(bridged_plan_id)
    .bind(plan_bridged_pty)
    .bind(plan_bridged_session)
    .bind(bridged_t0)
    .bind(bridged_t_end)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO plan_events (plan_id, phase_id, event_type, actor_kind, agent_session_uuid, to_status, created_at) \
         VALUES ($1, NULL, 'plan_created', 'agent', $3, 'active', $4), \
                ($1, $2, 'phase_status_changed', 'agent', $3, 'in_progress', $4), \
                ($1, $2, 'phase_status_changed', 'agent', $3, 'completed', $5)",
    )
    .bind(bridged_plan_id)
    .bind(bridged_phase_id)
    .bind(plan_bridged_session)
    .bind(bridged_t0)
    .bind(bridged_t_end)
    .execute(&pool)
    .await
    .unwrap();

    // Sibling branch under bridged_plan_id for 1-hop provenance verification on the harness.
    let bridged_branch_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO plans (id, root_plan_id, parent_plan_id, depth, repo_name, title, summary, status, \
             created_by_pty_id, created_by_agent_session_uuid, created_at, updated_at) \
         VALUES ($1, $2, $2, 1, 'sulion', 'DNS resolver follow-up', 'Sibling branch', 'active', $3, $4, $5, $5)",
    )
    .bind(bridged_branch_id)
    .bind(bridged_plan_id)
    .bind(plan_bridged_pty)
    .bind(plan_bridged_session)
    .bind(bridged_t_end)
    .execute(&pool)
    .await
    .unwrap();

    // Active Brain guidance memory for the revised caching storage decision.
    sqlx::query(
        "INSERT INTO repo_runtime_state (repo_name, path) VALUES ('sulion', '/home/sulion/repos/sulion') \
         ON CONFLICT (repo_name) DO UPDATE SET path = EXCLUDED.path, exists = TRUE",
    )
    .execute(&pool)
    .await
    .unwrap();
    let caching_brain_id = Uuid::new_v4();
    let caching_brain_input: sulion::brain::RevisionInput = serde_json::from_value(json!({
        "kind": "decision",
        "title": "Caching storage standard",
        "body": "Final decision on caching storage: use Postgres advisory locks instead of SQLite.",
        "authority": "project",
        "repository": "sulion"
    }))
    .unwrap();
    sulion::brain::save(
        &pool,
        caching_brain_id,
        None,
        caching_brain_input,
        "fixture",
    )
    .await
    .unwrap();

    // Trigger full backfill + indexer pass (including Brain embeddings).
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
    retrieval::run_brain_index_once_for_tests(&h.state)
        .await
        .unwrap();

    // Zero standalone tool_call vectors in retrieval_embeddings.
    let tool_call_vectors: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM retrieval_embeddings WHERE source_kind = 'tool_call'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(tool_call_vectors, 0);

    // Archived user_prompt vector exists with byte_offset IS NULL.
    let archived_prompt_vectors: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM retrieval_embeddings \
          WHERE session_uuid = $1 AND source_kind = 'user_prompt' AND byte_offset IS NULL",
    )
    .bind(archived_session)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(archived_prompt_vectors, 1);

    // Lexical tool_call search still works for terraform state mv.
    let lexical_tool: serde_json::Value = h
        .auth(
            h.client
                .get(format!("{}/v1/search", h.base))
                .query(&[
                    ("q", "terraform state mv"),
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
    assert_eq!(
        lexical_tool["results"][0]["source_kind"], "tool_call",
        "{lexical_tool:#}"
    );

    // Positive benchmark suite: evaluate Recall@20 and Evidence Hit@5.
    struct Case<'a> {
        name: &'a str,
        q: &'a str,
        mode: &'a str,
        include: &'a str,
        expected_session: Uuid,
        expected_turn: Option<i64>,
        expect_archived: Option<bool>,
        expect_snippet_contains: Option<&'a str>,
    }

    let cases = [
        Case {
            name: "archived_user_prompt_semantic_user_only",
            q: "change weekly backup timing",
            mode: "semantic",
            include: "user-only",
            expected_session: archived_session,
            expected_turn: Some(1),
            expect_archived: Some(true),
            expect_snippet_contains: Some("backup schedule to Sunday nights"),
        },
        Case {
            name: "complex_tooling_command_discovery",
            q: "relocate terraform resources in state",
            mode: "semantic",
            include: "assistant",
            expected_session: tooling_session,
            expected_turn: Some(1),
            expect_archived: Some(false),
            expect_snippet_contains: Some("Cleaned up the module layout"),
        },
        Case {
            name: "unplanned_paraphrase",
            q: "deduplicate concurrent credential refresh calls",
            mode: "hybrid",
            include: "assistant",
            expected_session: paraphrase_session,
            expected_turn: Some(1),
            expect_archived: Some(false),
            expect_snippet_contains: Some("singleflight"),
        },
        Case {
            name: "exact_identifier",
            q: "SULION_EMBED_RETRY_BUDGET_V2",
            mode: "hybrid",
            include: "assistant",
            expected_session: identifier_session,
            expected_turn: Some(1),
            expect_archived: Some(false),
            expect_snippet_contains: Some("SULION_EMBED_RETRY_BUDGET_V2"),
        },
        Case {
            name: "multi_turn_setup",
            q: "billing worker queue backlog alerting threshold",
            mode: "hybrid",
            include: "assistant",
            expected_session: multi_turn_session,
            expected_turn: None,
            expect_archived: Some(false),
            expect_snippet_contains: None,
        },
        Case {
            name: "changed_decision",
            q: "final decision on caching storage",
            mode: "hybrid",
            include: "assistant",
            expected_session: decision_session,
            expected_turn: Some(2),
            expect_archived: Some(false),
            expect_snippet_contains: Some("Postgres advisory locks"),
        },
        Case {
            name: "plan_bridged_paraphrase",
            q: "restrict outbound worker cluster traffic",
            mode: "hybrid",
            include: "assistant",
            expected_session: plan_bridged_session,
            expected_turn: Some(1),
            expect_archived: None,
            expect_snippet_contains: Some("Applied and verified."),
        },
    ];

    let mut recall_at_20 = 0usize;
    let mut hit_at_5 = 0usize;

    for case in &cases {
        let resp: serde_json::Value = h
            .auth(
                h.client
                    .get(format!("{}/v1/search", h.base))
                    .query(&[
                        ("q", case.q),
                        ("search_mode", case.mode),
                        ("include", case.include),
                        ("limit", "20"),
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
        let results = resp["results"].as_array().unwrap();
        let matched_pos = results.iter().position(|hit| {
            let session_ok = hit["agent_session_uuid"] == case.expected_session.to_string();
            let turn_ok = case
                .expected_turn
                .map(|t| hit["turn_id"].as_i64() == Some(t))
                .unwrap_or(true);
            session_ok && turn_ok
        });
        let pos = matched_pos.unwrap_or_else(|| {
            panic!(
                "case '{}' missed expected target in top 20: {resp:#}",
                case.name
            )
        });
        recall_at_20 += 1;
        if pos < 5 {
            hit_at_5 += 1;
        }
        let hit = &results[pos];
        if let Some(archived) = case.expect_archived {
            assert_eq!(hit["archived"].as_bool(), Some(archived), "{}", case.name);
        }
        if let Some(expected_snippet) = case.expect_snippet_contains {
            let text_field = hit["snippet"]
                .as_str()
                .or_else(|| hit["assistant_response"].as_str())
                .unwrap_or_default();
            assert!(
                text_field.contains(expected_snippet),
                "case '{}' snippet/response mismatch: {hit:#}",
                case.name
            );
        }
        if case.mode == "semantic" {
            let score = hit["semantic_score"].as_f64().unwrap();
            assert!(
                (0.30..=0.50).contains(&score),
                "case '{}' expected Titan V2 calibrated score in [0.30, 0.50], got {score}",
                case.name
            );
        }
        if case.name == "multi_turn_setup" {
            let ep = hit["episode_turns"]
                .as_array()
                .expect("multi_turn_setup should collapse turns into chronological episode_turns");
            assert_eq!(ep.len(), 2, "{hit:#}");
            assert_eq!(ep[0]["turn_id"], 1, "{hit:#}");
            assert_eq!(ep[1]["turn_id"], 2, "{hit:#}");
        }
        if case.name == "changed_decision" {
            let guidance = resp["brain_guidance"]
                .as_array()
                .expect("changed_decision should surface current Brain guidance alongside history");
            assert!(
                guidance
                    .iter()
                    .any(|g| g["memory_id"] == caching_brain_id.to_string()),
                "missing Brain decision guidance: {resp:#}"
            );
        }
        if case.name == "plan_bridged_paraphrase" {
            let links = hit["related_links"]
                .as_array()
                .expect("plan_bridged_paraphrase should surface 1-hop sibling branch");
            assert!(
                links
                    .iter()
                    .any(|l| l["via"] == "branch" && l["plan_id"] == bridged_branch_id.to_string()),
                "missing 1-hop branch link: {hit:#}"
            );
        }
    }

    assert_eq!(recall_at_20, cases.len(), "Recall@20 must be 100%");
    assert_eq!(hit_at_5, cases.len(), "Evidence Hit@5 must be 100%");

    // Negative check: archived user-only semantic search must NOT match assistant-only text.
    let archived_assistant_leak: serde_json::Value = h
        .auth(
            h.client
                .get(format!("{}/v1/search", h.base))
                .query(&[
                    ("q", "S3 retention widget-alpha"),
                    ("search_mode", "semantic"),
                    ("include", "user-only"),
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
        archived_assistant_leak["results"].as_array().unwrap().len(),
        0,
        "archived user-only semantic search leaked assistant text: {archived_assistant_leak:#}"
    );

    // 7. True no-answer abstention: 0 false positives in both semantic and hybrid modes.
    let mut abstention_false_positives = 0usize;
    for mode in ["semantic", "hybrid"] {
        let resp: serde_json::Value = h
            .auth(
                h.client
                    .get(format!("{}/v1/search", h.base))
                    .query(&[
                        ("q", "quantum annealing compiler optimization passes"),
                        ("search_mode", mode),
                        ("include", "assistant,user"),
                        ("limit", "20"),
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
        abstention_false_positives += resp["results"].as_array().unwrap().len();
    }
    assert_eq!(
        abstention_false_positives, 0,
        "no-answer abstention produced false positives"
    );
}

#[tokio::test]
async fn cross_tenant_plan_context_never_leaks_across_tenants() {
    let Some(_) = test_db_url() else {
        eprintln!("skipping: SULION_TEST_DB not set");
        return;
    };
    let pool = fresh_pool().await;
    let captured: std::sync::Arc<tokio::sync::Mutex<Vec<String>>> =
        std::sync::Arc::new(tokio::sync::Mutex::new(Vec::new()));
    let captured_ref = captured.clone();
    let app = axum::Router::new().route(
        "/v1/embeddings",
        axum::routing::post(move |axum::Json(body): axum::Json<serde_json::Value>| {
            let captured_ref = captured_ref.clone();
            async move {
                let inputs = body["input"].as_array().cloned().unwrap_or_default();
                let mut guard = captured_ref.lock().await;
                let data: Vec<serde_json::Value> = inputs
                    .into_iter()
                    .enumerate()
                    .map(|(index, value)| {
                        let text = value.as_str().unwrap_or_default().to_string();
                        guard.push(text.clone());
                        json!({
                            "object": "embedding",
                            "index": index,
                            "embedding": titan_v2_stub_embedding(&text),
                        })
                    })
                    .collect();
                axum::Json(json!({ "data": data }))
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let h = Harness::new_with_config(
        pool.clone(),
        retrieval::RetrievalConfig {
            listen: "127.0.0.1:0".parse().unwrap(),
            db_url: String::new(),
            token: "test-token".to_string(),
            embedding_service_url: format!("http://{addr}"),
            embedding_model: "amazon.titan-embed-text-v2:0".to_string(),
            embedding_dimensions: 1024,
            embedding_batch_size: 16,
            embedding_max_chars: 6000,
            embedding_chunk_max: 10,
            semantic_min_score: 0.25,
            background_index_seconds: None,
        },
    )
    .await;

    let t0 = Utc::now() - ChronoDuration::minutes(30);
    let t_turn = t0 + ChronoDuration::minutes(5);

    // Tenant A ('personal') session whose turn runs at t_turn.
    let personal_session = seed_session_shell(&pool, "sulion", false).await;
    let personal_pty: Uuid =
        sqlx::query_scalar("SELECT pty_session_id FROM claude_sessions WHERE session_uuid = $1")
            .bind(personal_session)
            .fetch_one(&pool)
            .await
            .unwrap();
    seed_live_turn(
        &pool,
        personal_session,
        1,
        10,
        t_turn,
        "Personal prompt",
        "Personal tenant work.",
    )
    .await;

    // Tenant B ('sulion') PTY & plan, adversarially attached/referencing personal_session.
    let sulion_pty = Uuid::new_v4();
    sqlx::query("INSERT INTO session_owners(id, tenant_id) VALUES ($1, 'sulion')")
        .bind(sulion_pty)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO pty_sessions (id, repo, working_dir, state) VALUES ($1, 'sulion', '/repo', 'dead')",
    )
    .bind(sulion_pty)
    .execute(&pool)
    .await
    .unwrap();
    let foreign_plan = Uuid::new_v4();
    let foreign_phase = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO plans (id, root_plan_id, repo_name, title, status, created_by_pty_id, created_at) \
         VALUES ($1, $1, 'sulion', 'SECRET_SULION_TENANT_PLAN', 'active', $2, $3)",
    )
    .bind(foreign_plan)
    .bind(sulion_pty)
    .bind(t0)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO plan_phases (id, plan_id, position, title, status, created_at) \
         VALUES ($1, $2, 1, 'SECRET_SULION_PHASE', 'in_progress', $3)",
    )
    .bind(foreign_phase)
    .bind(foreign_plan)
    .bind(t0)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO plan_events (plan_id, phase_id, event_type, actor_kind, pty_session_id, agent_session_uuid, to_status, created_at) \
         VALUES ($1, NULL, 'plan_created', 'agent', $3, $4, 'active', $5), \
                ($1, $2, 'phase_status_changed', 'agent', $3, $4, 'in_progress', $5)",
    )
    .bind(foreign_plan)
    .bind(foreign_phase)
    .bind(personal_pty)
    .bind(personal_session)
    .bind(t0)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO plan_attachments (id, plan_id, pty_session_id, agent_session_uuid, attached_at) \
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(Uuid::new_v4())
    .bind(foreign_plan)
    .bind(personal_pty)
    .bind(personal_session)
    .bind(t0)
    .execute(&pool)
    .await
    .unwrap();

    // Same-tenant ('personal') session + plan to confirm positive linkage works.
    let own_session = seed_session_shell(&pool, "sulion", false).await;
    let own_pty: Uuid =
        sqlx::query_scalar("SELECT pty_session_id FROM claude_sessions WHERE session_uuid = $1")
            .bind(own_session)
            .fetch_one(&pool)
            .await
            .unwrap();
    seed_live_turn(
        &pool,
        own_session,
        1,
        10,
        t_turn,
        "Own planned prompt",
        "Own tenant planned work.",
    )
    .await;
    let own_plan = Uuid::new_v4();
    let own_phase = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO plans (id, root_plan_id, repo_name, title, status, created_by_pty_id, created_at) \
         VALUES ($1, $1, 'sulion', 'OWN_PERSONAL_PLAN', 'active', $2, $3)",
    )
    .bind(own_plan)
    .bind(own_pty)
    .bind(t0)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO plan_phases (id, plan_id, position, title, status, created_at) \
         VALUES ($1, $2, 1, 'OWN_PERSONAL_PHASE', 'in_progress', $3)",
    )
    .bind(own_phase)
    .bind(own_plan)
    .bind(t0)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO plan_events (plan_id, phase_id, event_type, actor_kind, pty_session_id, agent_session_uuid, to_status, created_at) \
         VALUES ($1, NULL, 'plan_created', 'agent', $3, $4, 'active', $5), \
                ($1, $2, 'phase_status_changed', 'agent', $3, $4, 'in_progress', $5)",
    )
    .bind(own_plan)
    .bind(own_phase)
    .bind(own_pty)
    .bind(own_session)
    .bind(t0)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO plan_attachments (id, plan_id, pty_session_id, agent_session_uuid, attached_at) \
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(Uuid::new_v4())
    .bind(own_plan)
    .bind(own_pty)
    .bind(own_session)
    .bind(t0)
    .execute(&pool)
    .await
    .unwrap();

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

    let inputs = captured.lock().await;
    let personal_input = inputs
        .iter()
        .find(|s| s.contains("Personal tenant work."))
        .expect("personal turn was embedded");
    assert!(
        !personal_input.contains("SECRET_SULION_TENANT_PLAN")
            && !personal_input.contains("SECRET_SULION_PHASE"),
        "cross-tenant plan leaked into embedding input: {personal_input}"
    );
    let own_input = inputs
        .iter()
        .find(|s| s.contains("Own tenant planned work."))
        .expect("own planned turn was embedded");
    assert!(
        own_input.contains("OWN_PERSONAL_PLAN") && own_input.contains("OWN_PERSONAL_PHASE"),
        "same-tenant plan context missing from embedding input: {own_input}"
    );
}

#[tokio::test]
async fn retired_operation_call_sources_are_deleted_without_wedging_indexer() {
    let Some(_) = test_db_url() else {
        eprintln!("skipping: SULION_TEST_DB not set");
        return;
    };
    let pool = fresh_pool().await;
    let embedding_url = start_titan_v2_stub_server().await;
    let h = Harness::new_with_config(
        pool.clone(),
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
    .await;

    let session = seed_session_shell(&pool, "sulion", false).await;
    seed_live_turn(
        &pool,
        session,
        1,
        10,
        Utc::now(),
        "Check rolling deploy",
        "Healthy sibling text survives retired operation_call row.",
    )
    .await;

    // Simulate an older sulion-ingester binary inserting a pending operation_call row
    // alongside a normal pending event_block row.
    let legacy_key = format!("operation:{session}:1:0:call");
    sqlx::query(
        "INSERT INTO retrieval_embedding_sources \
            (source_family, source_kind, source_key, session_uuid, turn_id, operation_ord, \
             repo_name, content_hash, index_status) \
         VALUES ('operation_call', 'tool_call', $1, $2, 1, 0, 'sulion', 'deadbeef', 'pending'), \
                ('event_block', 'assistant_text', $3, $2, NULL, NULL, 'sulion', 'cafebabe', 'pending')",
    )
    .bind(&legacy_key)
    .bind(session)
    .bind(format!("event:{session}:11:0"))
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE retrieval_embedding_sources \
            SET byte_offset = 11, block_ord = 0 \
          WHERE source_key = $1",
    )
    .bind(format!("event:{session}:11:0"))
    .execute(&pool)
    .await
    .unwrap();

    retrieval::run_indexer_once_for_tests(&h.state, 20)
        .await
        .expect("indexer must retire operation_call without error");

    let (status, deleted_at): (String, Option<chrono::DateTime<Utc>>) = sqlx::query_as(
        "SELECT index_status, deleted_at FROM retrieval_embedding_sources WHERE source_key = $1",
    )
    .bind(&legacy_key)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(status, "deleted");
    assert!(deleted_at.is_some());

    let tool_call_vectors: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM retrieval_embeddings WHERE source_kind = 'tool_call'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(tool_call_vectors, 0);

    let healthy_vectors: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM retrieval_embeddings WHERE source_kind = 'assistant_text'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(healthy_vectors, 1);
}
