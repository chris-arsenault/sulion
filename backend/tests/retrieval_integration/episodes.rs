use super::*;
use chrono::Duration as ChronoDuration;
use serde_json::Value;
use sulion::brain::{Relation, RelationKind, RevisionInput};

async fn seed_turn_with_ord(
    pool: &db::Pool,
    session_uuid: Uuid,
    (turn_id, turn_ord): (i64, i32),
    byte_offset: i64,
    ts: chrono::DateTime<Utc>,
    user_prompt: &str,
    assistant_text: &str,
) {
    sqlx::query(
        "INSERT INTO events \
            (session_uuid, byte_offset, timestamp, kind, payload, agent, speaker, content_kind, search_text) \
         VALUES ($1, $2, $3, 'message', '{}'::jsonb, 'codex', 'user', 'text', $4), \
                ($1, $5, $3, 'message', '{}'::jsonb, 'codex', 'assistant', 'text', $6)",
    )
    .bind(session_uuid)
    .bind(byte_offset)
    .bind(ts)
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
            (session_uuid, turn_id, turn_ord, is_sidechain_turn, preview, user_prompt_text, \
             start_timestamp, end_timestamp, duration_ms, event_count, operation_count, thinking_count, markdown) \
         VALUES ($1, $2, $3, false, $4, $4, $5, $5, 0, 2, 0, 0, $6)",
    )
    .bind(session_uuid)
    .bind(turn_id)
    .bind(turn_ord)
    .bind(user_prompt)
    .bind(ts)
    .bind(format!("User: {user_prompt}\nAssistant: {assistant_text}"))
    .execute(pool)
    .await
    .unwrap();
}

async fn seed_turn(
    pool: &db::Pool,
    session_uuid: Uuid,
    turn_id: i64,
    byte_offset: i64,
    ts: chrono::DateTime<Utc>,
    user_prompt: &str,
    assistant_text: &str,
) {
    seed_turn_with_ord(
        pool,
        session_uuid,
        (turn_id, turn_id as i32),
        byte_offset,
        ts,
        user_prompt,
        assistant_text,
    )
    .await;
}

async fn search_json(h: &Harness, params: &[(&str, &str)]) -> Value {
    let resp = h
        .auth(h.client.get(format!("{}/v1/search", h.base)).query(params))
        .send()
        .await
        .unwrap();
    let status = resp.status();
    let body: Value = resp.json().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{body:#}");
    body
}

#[tokio::test]
async fn root_plan_collapse_balanced_budget_refill_and_session_cap() {
    let Some(_) = test_db_url() else {
        eprintln!("skipping: SULION_TEST_DB not set");
        return;
    };
    let pool = fresh_pool().await;
    let base = Utc::now() - ChronoDuration::hours(2);

    // Seed 1 root plan + 5 matching sibling branches sharing root_plan_id.
    let plan_session = seed_empty_session(&pool, "sulion").await;
    let plan_pty: Uuid =
        sqlx::query_scalar("SELECT pty_session_id FROM claude_sessions WHERE session_uuid = $1")
            .bind(plan_session)
            .fetch_one(&pool)
            .await
            .unwrap();
    let root_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO plan_nodes (id, repo_name, parent_id, position, title, body, state, \
             created_by_pty_id, created_by_agent_session_uuid, created_at, updated_at) \
         VALUES ($1, 'sulion', NULL, 1, 'Nebula rollout root', 'Coordinate nebula rollout', 'in_progress', $2, $3, $4, $4)",
    )
    .bind(root_id)
    .bind(plan_pty)
    .bind(plan_session)
    .bind(base + ChronoDuration::minutes(10))
    .execute(&pool)
    .await
    .unwrap();

    let mut branch_ids = Vec::new();
    for i in 1..=5 {
        let bid = Uuid::new_v4();
        branch_ids.push(bid);
        sqlx::query(
            "INSERT INTO plan_nodes (id, repo_name, parent_id, position, title, body, state, \
                 created_by_pty_id, created_by_agent_session_uuid, created_at, updated_at) \
             VALUES ($1, 'sulion', $2, $7, $3, 'Nebula rollout branch work', 'in_progress', $4, $5, $6, $6)",
        )
        .bind(bid)
        .bind(root_id)
        .bind(format!("Nebula rollout branch {i}"))
        .bind(plan_pty)
        .bind(plan_session)
        .bind(base + ChronoDuration::minutes(10 - i))
        .bind(i as i32)
        .execute(&pool)
        .await
        .unwrap();
    }

    // Seed 9 unrelated direct transcript sessions so a limit=10 page can fill completely.
    for i in 0..9 {
        let sess = seed_empty_session(&pool, "sulion").await;
        seed_turn(
            &pool,
            sess,
            1,
            10,
            base + ChronoDuration::minutes(20 + i),
            "Inspect rollout notes",
            &format!("Verified nebula rollout step {i} directly in transcript."),
        )
        .await;
    }

    let h = Harness::new(pool.clone()).await;
    let body = search_json(
        &h,
        &[
            ("q", "nebula rollout"),
            ("repo", "sulion"),
            ("search_mode", "lexical"),
            ("limit", "10"),
        ],
    )
    .await;
    let results = body["results"].as_array().unwrap();
    assert_eq!(results.len(), 10, "should fill up to limit=10: {body:#}");

    let plan_hits: Vec<&Value> = results
        .iter()
        .filter(|r| r["source_kind"] == "plan")
        .collect();
    let transcript_hits: Vec<&Value> = results
        .iter()
        .filter(|r| r["source_kind"] != "plan" && r["source_kind"] != "session_topics")
        .collect();

    // All 6 plans (root + 5 branches) collapse into 1 root entry, plans come first,
    // and direct transcript hits fill the remaining 9 slots.
    assert_eq!(
        plan_hits.len(),
        1,
        "6 plans under 1 root must collapse to 1: {body:#}"
    );
    assert_eq!(results[0]["source_kind"], "plan");
    assert_eq!(plan_hits[0]["root_plan_id"], root_id.to_string());
    let collapsed = plan_hits[0]["related_branches"]
        .as_array()
        .expect("collapsed sibling branches must be attached");
    assert_eq!(collapsed.len(), 5, "{body:#}");
    assert_eq!(transcript_hits.len(), 9, "{body:#}");

    // Now seed 7 MORE distinct root plans (8 distinct roots total) with a separate keyword
    // that only has 2 direct transcript hits -> verify balanced budget + refill to limit=10!
    for i in 0..8 {
        let rid = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO plan_nodes (id, repo_name, parent_id, position, title, body, state, \
                 created_by_pty_id, created_by_agent_session_uuid, created_at, updated_at) \
             VALUES ($1, 'sulion', NULL, $6, $2, 'Orion refill work', 'in_progress', $3, $4, $5, $5)",
        )
        .bind(rid)
        .bind(format!("Orion migration root {i}"))
        .bind(plan_pty)
        .bind(plan_session)
        .bind(base + ChronoDuration::minutes(40 + i))
        .bind((i + 2) as i32)
        .execute(&pool)
        .await
        .unwrap();
    }
    for i in 0..2 {
        let sess = seed_empty_session(&pool, "sulion").await;
        seed_turn(
            &pool,
            sess,
            1,
            10,
            base + ChronoDuration::minutes(60 + i),
            "Check orion migration",
            &format!("Direct transcript orion migration verification {i}."),
        )
        .await;
    }

    let refilled = search_json(
        &h,
        &[
            ("q", "orion migration"),
            ("repo", "sulion"),
            ("search_mode", "lexical"),
            ("limit", "10"),
        ],
    )
    .await;
    let refilled_results = refilled["results"].as_array().unwrap();
    assert_eq!(
        refilled_results.len(),
        10,
        "unused direct slots must refill plans: {refilled:#}"
    );
    let refilled_plans = refilled_results
        .iter()
        .filter(|r| r["source_kind"] == "plan")
        .count();
    let refilled_direct = refilled_results
        .iter()
        .filter(|r| r["source_kind"] == "assistant_text")
        .count();
    assert_eq!(refilled_plans, 8, "{refilled:#}");
    assert_eq!(refilled_direct, 2, "{refilled:#}");

    // Also test limit=6 with 8 distinct roots + 2 direct hits -> plans capped at (6/2)=3,
    // 2 direct hits take 2 slots, 1 unused slot refills 1 more plan => 4 plans + 2 direct = 6,
    // and never a plan-only page!
    let balanced = search_json(
        &h,
        &[
            ("q", "orion migration"),
            ("repo", "sulion"),
            ("search_mode", "lexical"),
            ("limit", "6"),
        ],
    )
    .await;
    let bal_results = balanced["results"].as_array().unwrap();
    assert_eq!(bal_results.len(), 6);
    assert_eq!(bal_results[0]["source_kind"], "plan");
    let bal_direct = bal_results
        .iter()
        .filter(|r| r["source_kind"] == "assistant_text")
        .count();
    assert_eq!(
        bal_direct, 2,
        "direct hits must never be crowded out: {balanced:#}"
    );

    // Per-session cap: session A has 4 distant matching episodes, session B has 2 matching episodes.
    // With limit=4, session A must be capped at 2 on pass 1 so session B also surfaces.
    let sess_a = seed_empty_session(&pool, "sulion").await;
    let sess_b = seed_empty_session(&pool, "sulion").await;
    for (idx, turn_id) in [1_i64, 10, 20, 30].into_iter().enumerate() {
        seed_turn(
            &pool,
            sess_a,
            turn_id,
            (idx as i64 + 1) * 10,
            base + ChronoDuration::minutes(90 + idx as i64),
            "Audit quasar token",
            "quasar_cap_marker quasar_cap_marker quasar_cap_marker",
        )
        .await;
    }
    for (idx, turn_id) in [1_i64, 10].into_iter().enumerate() {
        seed_turn(
            &pool,
            sess_b,
            turn_id,
            (idx as i64 + 1) * 10,
            base + ChronoDuration::minutes(70 + idx as i64),
            "Audit quasar token in second session",
            "quasar_cap_marker verified in session B",
        )
        .await;
    }
    let capped = search_json(
        &h,
        &[
            ("q", "quasar_cap_marker"),
            ("repo", "sulion"),
            ("search_mode", "lexical"),
            ("limit", "4"),
        ],
    )
    .await;
    let cap_results = capped["results"].as_array().unwrap();
    assert_eq!(cap_results.len(), 4, "{capped:#}");
    let sess_a_count = cap_results
        .iter()
        .filter(|r| r["agent_session_uuid"] == sess_a.to_string())
        .count();
    let sess_b_count = cap_results
        .iter()
        .filter(|r| r["agent_session_uuid"] == sess_b.to_string())
        .count();
    assert_eq!(
        sess_a_count, 2,
        "session A must be capped at 2 episodes: {capped:#}"
    );
    assert_eq!(
        sess_b_count, 2,
        "session B must surface under per-session cap: {capped:#}"
    );
}

#[tokio::test]
async fn multi_turn_chronological_episode_for_plan_and_direct_topic() {
    let Some(_) = test_db_url() else {
        eprintln!("skipping: SULION_TEST_DB not set");
        return;
    };
    let pool = fresh_pool().await;
    let t0 = Utc::now() - ChronoDuration::hours(2);

    // 1. Plan investigation with earlier planning/question turn and later verification/fix turn.
    let plan_session = seed_empty_session(&pool, "sulion").await;
    let plan_pty: Uuid =
        sqlx::query_scalar("SELECT pty_session_id FROM claude_sessions WHERE session_uuid = $1")
            .bind(plan_session)
            .fetch_one(&pool)
            .await
            .unwrap();
    seed_turn(
        &pool,
        plan_session,
        1,
        10,
        t0,
        "Why does the webhook retry queue stall on bursty traffic?",
        "Checking backoff timers and worker concurrency limits.",
    )
    .await;
    seed_turn(
        &pool,
        plan_session,
        2,
        20,
        t0 + ChronoDuration::minutes(15),
        "Apply the jittered backoff fix and verify burst drain.",
        "Added jittered exponential backoff and verified 10k webhook drain cleanly.",
    )
    .await;

    let plan_id = Uuid::new_v4();
    let phase_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO plan_nodes (id, repo_name, parent_id, position, title, body, state, \
             created_by_pty_id, created_by_agent_session_uuid, created_at, updated_at) \
         VALUES ($1, 'sulion', NULL, 1, 'Webhook retry queue fix', 'Fix webhook stall under bursts', 'done', \
                 $2, $3, $4, $5)",
    )
    .bind(plan_id)
    .bind(plan_pty)
    .bind(plan_session)
    .bind(t0 + ChronoDuration::minutes(5))
    .bind(t0 + ChronoDuration::minutes(20))
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO plan_nodes (id, repo_name, parent_id, position, title, body, state, created_at, updated_at) \
         VALUES ($1, 'sulion', $2, 1, 'Jittered backoff', 'Fix webhook retry queue stall', 'done', $3, $4)",
    )
    .bind(phase_id)
    .bind(plan_id)
    .bind(t0 + ChronoDuration::minutes(5))
    .bind(t0 + ChronoDuration::minutes(20))
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO plan_attachments (id, node_id, pty_session_id, agent_session_uuid, attached_at, detached_at) \
         VALUES (gen_random_uuid(), $1, $2, $3, $4, $5)",
    )
    .bind(plan_id)
    .bind(plan_pty)
    .bind(plan_session)
    .bind(t0 + ChronoDuration::minutes(5))
    .bind(t0 + ChronoDuration::minutes(20))
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO plan_events (node_id, event_type, actor_kind, agent_session_uuid, to_state, created_at) \
         VALUES ($1, 'node_created', 'agent', $3, 'in_progress', $4), \
                ($2, 'node_state_changed', 'agent', $3, 'in_progress', $5), \
                ($2, 'node_state_changed', 'agent', $3, 'done', $6)",
    )
    .bind(plan_id)
    .bind(phase_id)
    .bind(plan_session)
    .bind(t0 + ChronoDuration::minutes(5))
    .bind(t0 + ChronoDuration::minutes(10))
    .bind(t0 + ChronoDuration::minutes(20))
    .execute(&pool)
    .await
    .unwrap();

    // 2. Direct transcript investigation indexed under a single session_topics range.
    let topic_session = seed_empty_session(&pool, "sulion").await;
    let topic_pty: Uuid =
        sqlx::query_scalar("SELECT pty_session_id FROM claude_sessions WHERE session_uuid = $1")
            .bind(topic_session)
            .fetch_one(&pool)
            .await
            .unwrap();
    let topic_gen = Uuid::new_v4();
    seed_turn(
        &pool,
        topic_session,
        10,
        100,
        t0 + ChronoDuration::minutes(30),
        "Why is telemetry_flush_loop leaking file descriptors?",
        "Investigating telemetry_flush_loop socket cleanup path.",
    )
    .await;
    seed_turn(
        &pool,
        topic_session,
        14,
        120,
        t0 + ChronoDuration::minutes(40),
        "Verify telemetry_flush_loop closes sockets on timeout.",
        "Fixed telemetry_flush_loop drop guard and confirmed FD count stays flat.",
    )
    .await;
    sqlx::query("UPDATE pty_sessions SET state = 'dead', ended_at = $2 WHERE id = $1")
        .bind(topic_pty)
        .bind(t0 + ChronoDuration::minutes(45))
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO timeline_session_state \
            (session_uuid, generation, revision, projection_version, projected_through, turn_count, total_event_count, latest_event_at) \
         VALUES ($1, $2, 1, 1, 121, 2, 4, $3)",
    )
    .bind(topic_session)
    .bind(topic_gen)
    .bind(t0 + ChronoDuration::minutes(40))
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO ingester_state (session_uuid, file_path, last_committed_byte_offset, closed_eof_at) \
         VALUES ($1, '/tmp/topic.jsonl', 121, $2)",
    )
    .bind(topic_session)
    .bind(t0 + ChronoDuration::minutes(46))
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO session_topics (session_uuid, generation, revision, first_turn, last_turn, turn_ids, subject) \
         VALUES ($1, $2, 1, 1, 2, ARRAY[10::BIGINT, 14::BIGINT], 'Fix telemetry_flush_loop FD leak')",
    )
    .bind(topic_session)
    .bind(topic_gen)
    .execute(&pool)
    .await
    .unwrap();

    let h = Harness::new(pool.clone()).await;

    // Verify Plan multi-turn chronological episode.
    let plan_resp = search_json(
        &h,
        &[
            ("q", "webhook retry queue"),
            ("repo", "sulion"),
            ("search_mode", "lexical"),
        ],
    )
    .await;
    let plan_hit = &plan_resp["results"][0];
    assert_eq!(plan_hit["source_kind"], "plan", "{plan_resp:#}");
    assert_eq!(plan_hit["plan_id"], plan_id.to_string());
    let plan_ep = plan_hit["episode_turns"]
        .as_array()
        .expect("plan hit should expose chronological episode_turns");
    assert_eq!(plan_ep.len(), 2, "{plan_hit:#}");
    assert_eq!(plan_ep[0]["agent_session_uuid"], plan_session.to_string());
    assert_eq!(plan_ep[0]["turn_id"], 1);
    assert!(plan_ep[0]["user_prompt"]
        .as_str()
        .unwrap()
        .contains("webhook retry queue stall"));
    assert_eq!(plan_ep[1]["agent_session_uuid"], plan_session.to_string());
    assert_eq!(plan_ep[1]["turn_id"], 2);
    assert!(plan_ep[1]["assistant_response"]
        .as_str()
        .unwrap()
        .contains("jittered exponential backoff"));

    // Verify Direct topic-anchored multi-turn chronological episode collapses turns 10 & 14 into 1 hit.
    let direct_resp = search_json(
        &h,
        &[
            ("q", "telemetry_flush_loop"),
            ("repo", "sulion"),
            ("search_mode", "lexical"),
            ("include", "assistant,user"),
        ],
    )
    .await;
    let direct_hits: Vec<&Value> = direct_resp["results"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["source_kind"] != "session_topics")
        .collect();
    assert_eq!(
        direct_hits.len(),
        1,
        "turns 10 and 14 in the same topic range must collapse to 1 episode: {direct_resp:#}"
    );
    let ep_turns = direct_hits[0]["episode_turns"]
        .as_array()
        .expect("collapsed direct episode must carry chronological episode_turns");
    assert_eq!(ep_turns.len(), 2, "{direct_resp:#}");
    assert_eq!(ep_turns[0]["agent_session_uuid"], topic_session.to_string());
    assert_eq!(ep_turns[0]["turn_id"], 10);
    assert!(ep_turns[0]["user_prompt"]
        .as_str()
        .unwrap()
        .contains("leaking file descriptors"));
    assert_eq!(ep_turns[1]["agent_session_uuid"], topic_session.to_string());
    assert_eq!(ep_turns[1]["turn_id"], 14);
    assert!(ep_turns[1]["assistant_response"]
        .as_str()
        .unwrap()
        .contains("confirmed FD count stays flat"));

    // 3. Unindexed direct session with realistic byte-offset turn_ids (1024, 4890, 50000)
    // and sequential turn_ords (0, 1, 10): ord 0 & 1 must collapse into 1 episode while
    // ord 10 stays a distinct episode.
    let byte_offset_session = seed_empty_session(&pool, "sulion").await;
    seed_turn_with_ord(
        &pool,
        byte_offset_session,
        (1024, 0),
        1024,
        t0 + ChronoDuration::minutes(50),
        "Check byteoffset_cluster_probe initial read",
        "Inspecting byteoffset_cluster_probe state.",
    )
    .await;
    seed_turn_with_ord(
        &pool,
        byte_offset_session,
        (4890, 1),
        4890,
        t0 + ChronoDuration::minutes(52),
        "Apply byteoffset_cluster_probe fix",
        "Verified byteoffset_cluster_probe fix cleanly.",
    )
    .await;
    seed_turn_with_ord(
        &pool,
        byte_offset_session,
        (50000, 10),
        50000,
        t0 + ChronoDuration::minutes(70),
        "Later byteoffset_cluster_probe follow-up",
        "Re-checked byteoffset_cluster_probe in a separate later turn.",
    )
    .await;

    let offset_resp = search_json(
        &h,
        &[
            ("q", "byteoffset_cluster_probe"),
            ("repo", "sulion"),
            ("search_mode", "lexical"),
            ("include", "assistant,user"),
        ],
    )
    .await;
    let offset_hits = offset_resp["results"].as_array().unwrap();
    assert_eq!(
        offset_hits.len(),
        2,
        "ord 0 & 1 (turn_ids 1024 & 4890) must collapse while ord 10 (50000) stays separate: {offset_resp:#}"
    );
    let collapsed_ep = offset_hits
        .iter()
        .find(|hit| {
            hit["episode_turns"]
                .as_array()
                .is_some_and(|turns| turns.len() == 2)
        })
        .expect("expected collapsed 2-turn episode for turn_ids 1024 and 4890");
    let collapsed_turns = collapsed_ep["episode_turns"].as_array().unwrap();
    assert_eq!(collapsed_turns[0]["turn_id"], 1024);
    assert_eq!(collapsed_turns[1]["turn_id"], 4890);
    assert!(
        offset_hits
            .iter()
            .any(|hit| hit["turn_id"] == 50000 && hit.get("episode_turns").is_none()),
        "distant turn_ord 10 (turn_id 50000) must remain a single-turn episode: {offset_resp:#}"
    );
}

#[tokio::test]
async fn brain_guidance_surfaces_with_conflicts_supersedes_and_tenant_isolation() {
    let Some(_) = test_db_url() else {
        eprintln!("skipping: SULION_TEST_DB not set");
        return;
    };
    let pool = fresh_pool().await;
    sqlx::query(
        "INSERT INTO repo_runtime_state (repo_name, path) VALUES ('sulion', '/repo') \
         ON CONFLICT (repo_name) DO UPDATE SET path = EXCLUDED.path, exists = TRUE",
    )
    .execute(&pool)
    .await
    .unwrap();

    let save_mem = |id: Uuid, value: Value| {
        let pool = pool.clone();
        async move {
            let input: RevisionInput = serde_json::from_value(value).unwrap();
            sulion::brain::save(&pool, id, None, input, "fixture")
                .await
                .unwrap()
        }
    };

    // 1. Mandatory guidance.
    let mandatory_id = Uuid::new_v4();
    save_mem(
        mandatory_id,
        json!({
            "kind": "guidance",
            "title": "Always verify LAN path first",
            "body": "Keep deployment diagnostics scoped to LAN before public ingress.",
            "authority": "user",
            "mandatory": true,
            "repository": "sulion"
        }),
    )
    .await;

    // 2. Supersedes pair: old memory superseded by newer memory of equal authority.
    let old_cache_id = Uuid::new_v4();
    let new_cache_id = Uuid::new_v4();
    save_mem(
        old_cache_id,
        json!({
            "kind": "decision",
            "title": "Legacy cachepool rule",
            "body": "Use local sqlite for cachepool coordination.",
            "authority": "project",
            "repository": "sulion"
        }),
    )
    .await;
    save_mem(
        new_cache_id,
        json!({
            "kind": "decision",
            "title": "Current cachepool rule",
            "body": "Use Postgres advisory locks for cachepool coordination.",
            "authority": "project",
            "repository": "sulion",
            "relations": [Relation {
                kind: RelationKind::Supersedes,
                target_id: old_cache_id,
                target_revision: 1,
            }]
        }),
    )
    .await;

    // 3. Contradicts pair: both remain active and surface conflict warnings.
    let conflict_a = Uuid::new_v4();
    let conflict_b = Uuid::new_v4();
    save_mem(
        conflict_a,
        json!({
            "kind": "lesson",
            "title": "Cachepool TTL short",
            "body": "Keep cachepool TTL under 30 seconds.",
            "authority": "observation",
            "repository": "sulion"
        }),
    )
    .await;
    save_mem(
        conflict_b,
        json!({
            "kind": "lesson",
            "title": "Cachepool TTL long",
            "body": "Keep cachepool TTL at 300 seconds to avoid churn.",
            "authority": "observation",
            "repository": "sulion",
            "relations": [Relation {
                kind: RelationKind::Contradicts,
                target_id: conflict_a,
                target_revision: 1,
            }]
        }),
    )
    .await;

    // 4. Foreign-tenant ('sulion' tenant) Brain memory that must NEVER leak to 'personal'.
    let foreign_mem_id = Uuid::new_v4();
    save_mem(
        foreign_mem_id,
        json!({
            "kind": "guidance",
            "title": "FOREIGN_SULION_TENANT_CACHEPOOL_SECRET",
            "body": "Top secret sulion-tenant cachepool policy.",
            "authority": "user",
            "mandatory": true,
            "repository": "sulion"
        }),
    )
    .await;
    sqlx::query("UPDATE brain_memories SET owner_id = tenant_root('sulion') WHERE id = $1")
        .bind(foreign_mem_id)
        .execute(&pool)
        .await
        .unwrap();

    // 5. Global (non-repo-scoped) Brain memory to verify scope=all doesn't leak repo-scoped memories.
    let global_mem_id = Uuid::new_v4();
    save_mem(
        global_mem_id,
        json!({
            "kind": "guidance",
            "title": "Global cachepool convention",
            "body": "Document cachepool timeout assumptions across repositories.",
            "authority": "user",
            "mandatory": false
        }),
    )
    .await;

    // 6. Historical transcript turn on the same topic — must NOT be hidden or erased.
    let hist_session = seed_empty_session(&pool, "sulion").await;
    seed_turn(
        &pool,
        hist_session,
        1,
        10,
        Utc::now() - ChronoDuration::hours(1),
        "How did we originally configure cachepool?",
        "Initially tested sqlite cachepool before switching to advisory locks.",
    )
    .await;

    let h = Harness::new(pool.clone()).await;
    let resp = search_json(
        &h,
        &[
            ("q", "cachepool"),
            ("repo", "sulion"),
            ("search_mode", "lexical"),
        ],
    )
    .await;

    let serialized = resp.to_string();
    assert!(
        !serialized.contains("FOREIGN_SULION_TENANT_CACHEPOOL_SECRET"),
        "foreign-tenant Brain memory leaked: {resp:#}"
    );

    let guidance = resp["brain_guidance"]
        .as_array()
        .expect("brain_guidance should be present");
    let ids: Vec<&str> = guidance
        .iter()
        .filter_map(|g| g["memory_id"].as_str())
        .collect();
    assert!(ids.contains(&mandatory_id.to_string().as_str()), "{resp:#}");
    assert!(ids.contains(&new_cache_id.to_string().as_str()), "{resp:#}");
    assert!(
        !ids.contains(&old_cache_id.to_string().as_str()),
        "superseded memory must not surface: {resp:#}"
    );
    assert!(ids.contains(&conflict_a.to_string().as_str()), "{resp:#}");
    assert!(ids.contains(&conflict_b.to_string().as_str()), "{resp:#}");

    let hit_a = guidance
        .iter()
        .find(|g| g["memory_id"] == conflict_a.to_string())
        .unwrap();
    assert!(
        hit_a["conflicts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["memory_id"] == conflict_b.to_string()),
        "contradicts warning missing: {hit_a:#}"
    );

    // Historical transcript turn must remain present in results.
    let results = resp["results"].as_array().unwrap();
    assert_eq!(results.len(), 1, "{resp:#}");
    assert_eq!(results[0]["agent_session_uuid"], hist_session.to_string());

    // Ordinary search must NOT spam brain_recall_events (log_recall = false).
    let recall_logs: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM brain_recall_events")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(recall_logs, 0);

    // Verify CLI renders Current Brain guidance ABOVE historical results with conflict warning.
    let output = tokio::process::Command::new(env!("CARGO_BIN_EXE_sulion"))
        .args([
            "retrieve",
            "search",
            "cachepool",
            "--mode",
            "lexical",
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
    let brain_pos = stdout
        .find("Current Brain guidance")
        .expect("CLI should print Current Brain guidance header");
    let hist_pos = stdout
        .find(&hist_session.to_string())
        .expect("CLI should print historical session hit");
    assert!(
        brain_pos < hist_pos,
        "Current Brain guidance must render above historical results:\n{stdout}"
    );
    assert!(
        stdout.contains("conflict:"),
        "CLI should print conflict warning:\n{stdout}"
    );

    // Verify scope=all with x-sulion-repo header does NOT leak repo-scoped Brain memories.
    let all_scope_resp: Value = h
        .auth(
            h.client
                .get(format!("{}/v1/search", h.base))
                .query(&[
                    ("q", "cachepool"),
                    ("scope", "all"),
                    ("search_mode", "lexical"),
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
    let all_guidance = all_scope_resp["brain_guidance"]
        .as_array()
        .expect("global Brain guidance should still surface on scope=all");
    let all_ids: Vec<&str> = all_guidance
        .iter()
        .filter_map(|g| g["memory_id"].as_str())
        .collect();
    assert!(
        all_ids.contains(&global_mem_id.to_string().as_str()),
        "global memory must surface on scope=all: {all_scope_resp:#}"
    );
    assert!(
        !all_ids.contains(&mandatory_id.to_string().as_str())
            && !all_ids.contains(&new_cache_id.to_string().as_str()),
        "repo-scoped Brain guidance must not leak on scope=all: {all_scope_resp:#}"
    );
}

#[tokio::test]
async fn bounded_one_hop_provenance_enforces_tenant_isolation_on_both_ends() {
    let Some(_) = test_db_url() else {
        eprintln!("skipping: SULION_TEST_DB not set");
        return;
    };
    let pool = fresh_pool().await;
    let t0 = Utc::now() - ChronoDuration::hours(2);

    // Visible personal-tenant parent session + turn writing backend/src/shared_router.rs.
    let parent_session = seed_empty_session(&pool, "sulion").await;
    let parent_pty: Uuid =
        sqlx::query_scalar("SELECT pty_session_id FROM claude_sessions WHERE session_uuid = $1")
            .bind(parent_session)
            .fetch_one(&pool)
            .await
            .unwrap();
    seed_turn(
        &pool,
        parent_session,
        1,
        10,
        t0,
        "Implement hyperion_router_edge changes",
        "Updated shared router for hyperion_router_edge.",
    )
    .await;
    sqlx::query(
        "INSERT INTO timeline_file_touches \
            (session_uuid, turn_id, touch_ord, repo_name, repo_rel_path, touch_kind, is_write) \
         VALUES ($1, 1, 0, 'sulion', 'backend/src/shared_router.rs', 'edit', TRUE)",
    )
    .bind(parent_session)
    .execute(&pool)
    .await
    .unwrap();

    // Visible root plan + visible subplan branch (branch does NOT match query lexically,
    // so it arrives purely via 1-hop provenance).
    let root_plan = Uuid::new_v4();
    let visible_branch = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO plan_nodes (id, repo_name, parent_id, position, title, body, state, \
             created_by_pty_id, created_by_agent_session_uuid, created_at, updated_at) \
         VALUES ($1, 'sulion', NULL, 1, 'Hyperion router rollout', 'hyperion_router_edge plan', 'in_progress', $2, $3, $4, $4)",
    )
    .bind(root_plan)
    .bind(parent_pty)
    .bind(parent_session)
    .bind(t0 + ChronoDuration::minutes(1))
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO plan_attachments (id, node_id, pty_session_id, agent_session_uuid, attached_at, detached_at) \
         VALUES (gen_random_uuid(), $1, $2, $3, $4, $5)",
    )
    .bind(root_plan)
    .bind(parent_pty)
    .bind(parent_session)
    .bind(t0 - ChronoDuration::minutes(1))
    .bind(t0 + ChronoDuration::minutes(5))
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO plan_events (node_id, event_type, actor_kind, agent_session_uuid, to_state, created_at) \
         VALUES ($1, 'node_created', 'agent', $2, 'in_progress', $3)",
    )
    .bind(root_plan)
    .bind(parent_session)
    .bind(t0)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO plan_nodes (id, repo_name, parent_id, position, title, body, state, \
             created_by_pty_id, created_by_agent_session_uuid, created_at, updated_at) \
         VALUES ($1, 'sulion', $2, 1, 'Visible sibling subplan', 'Followup branch', 'in_progress', $3, $4, $5, $5)",
    )
    .bind(visible_branch)
    .bind(root_plan)
    .bind(parent_pty)
    .bind(parent_session)
    .bind(t0 + ChronoDuration::minutes(2))
    .execute(&pool)
    .await
    .unwrap();

    // Visible child subagent session of parent_session.
    let visible_child = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO claude_sessions (session_uuid, pty_session_id, parent_session_uuid, agent, started_at) \
         VALUES ($1, $2, $3, 'codex', $4)",
    )
    .bind(visible_child)
    .bind(parent_pty)
    .bind(parent_session)
    .bind(t0 + ChronoDuration::minutes(3))
    .execute(&pool)
    .await
    .unwrap();
    seed_turn(
        &pool,
        visible_child,
        1,
        10,
        t0 + ChronoDuration::minutes(3),
        "Visible subagent verification task",
        "Subagent verified routes.",
    )
    .await;

    // Visible second session writing the exact same verified file.
    let visible_peer = seed_empty_session(&pool, "sulion").await;
    seed_turn(
        &pool,
        visible_peer,
        2,
        10,
        t0 + ChronoDuration::minutes(4),
        "Visible peer edit on shared router",
        "Refactored error mapping in shared router.",
    )
    .await;
    sqlx::query(
        "INSERT INTO timeline_file_touches \
            (session_uuid, turn_id, touch_ord, repo_name, repo_rel_path, touch_kind, is_write) \
         VALUES ($1, 2, 0, 'sulion', 'backend/src/shared_router.rs', 'edit', TRUE)",
    )
    .bind(visible_peer)
    .execute(&pool)
    .await
    .unwrap();

    // Adversarial foreign-tenant ('sulion' tenant) records connected by all 3 edge types!
    let foreign_pty = Uuid::new_v4();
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

    // 1) Foreign-tenant branch sharing root parent.
    let foreign_branch = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO plan_nodes (id, repo_name, parent_id, position, title, body, state, \
             owner_id, created_by_pty_id, created_at, updated_at) \
         VALUES ($1, 'sulion', $2, 2, 'FOREIGN_SECRET_BRANCH', 'Secret', 'in_progress', $3, $3, $4, $4)",
    )
    .bind(foreign_branch)
    .bind(root_plan)
    .bind(foreign_pty)
    .bind(t0 + ChronoDuration::minutes(10))
    .execute(&pool)
    .await
    .unwrap();

    // 2) Foreign-tenant child session with parent_session_uuid = parent_session (explicit foreign owner_id).
    let foreign_child = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO claude_sessions \
            (session_uuid, pty_session_id, parent_session_uuid, agent, started_at, owner_id) \
         VALUES ($1, $2, $3, 'codex', $4, $2)",
    )
    .bind(foreign_child)
    .bind(foreign_pty)
    .bind(parent_session)
    .bind(t0 + ChronoDuration::minutes(11))
    .execute(&pool)
    .await
    .unwrap();
    seed_turn(
        &pool,
        foreign_child,
        1,
        10,
        t0 + ChronoDuration::minutes(11),
        "FOREIGN_SECRET_CHILD_PROMPT",
        "FOREIGN_SECRET_CHILD_REPLY",
    )
    .await;

    // 3) Foreign-tenant session writing the exact same verified file (more recent than visible_peer!).
    let foreign_peer = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO claude_sessions (session_uuid, pty_session_id, agent, started_at, owner_id) \
         VALUES ($1, $2, 'codex', $3, $2)",
    )
    .bind(foreign_peer)
    .bind(foreign_pty)
    .bind(t0 + ChronoDuration::minutes(12))
    .execute(&pool)
    .await
    .unwrap();
    seed_turn(
        &pool,
        foreign_peer,
        1,
        10,
        t0 + ChronoDuration::minutes(12),
        "FOREIGN_SECRET_FILE_WRITE",
        "Secret foreign edit.",
    )
    .await;
    sqlx::query(
        "INSERT INTO timeline_file_touches \
            (session_uuid, turn_id, touch_ord, repo_name, repo_rel_path, touch_kind, is_write) \
         VALUES ($1, 1, 0, 'sulion', 'backend/src/shared_router.rs', 'edit', TRUE)",
    )
    .bind(foreign_peer)
    .execute(&pool)
    .await
    .unwrap();

    let h = Harness::new(pool.clone()).await;
    let resp = search_json(
        &h,
        &[
            ("q", "hyperion_router_edge"),
            ("repo", "sulion"),
            ("search_mode", "lexical"),
        ],
    )
    .await;

    let serialized = resp.to_string();
    assert!(
        !serialized.contains("FOREIGN_SECRET"),
        "foreign-tenant 1-hop link leaked: {resp:#}"
    );
    assert!(!serialized.contains(&foreign_branch.to_string()));
    assert!(!serialized.contains(&foreign_child.to_string()));
    assert!(!serialized.contains(&foreign_peer.to_string()));

    let hit = &resp["results"][0];
    assert_eq!(hit["source_kind"], "plan");
    let links = hit["related_links"]
        .as_array()
        .expect("top hit should carry bounded 1-hop related_links");
    assert_eq!(links.len(), 3, "{hit:#}");
    assert!(
        links
            .iter()
            .any(|l| l["via"] == "branch" && l["plan_id"] == visible_branch.to_string()),
        "missing visible branch link: {links:#?}"
    );
    assert!(
        links.iter().any(|l| l["via"] == "child_session"
            && l["agent_session_uuid"] == visible_child.to_string()
            && l["turn_id"] == 1),
        "missing visible child_session link: {links:#?}"
    );
    assert!(
        links.iter().any(|l| l["via"] == "shared_file"
            && l["agent_session_uuid"] == visible_peer.to_string()
            && l["turn_id"] == 2
            && l["file_path"] == "backend/src/shared_router.rs"),
        "missing visible shared_file link: {links:#?}"
    );

    // Verify CLI renders explicit `via branch`, `via child_session`, `via shared_file`.
    let output = tokio::process::Command::new(env!("CARGO_BIN_EXE_sulion"))
        .args([
            "retrieve",
            "search",
            "hyperion_router_edge",
            "--mode",
            "lexical",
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
    assert!(stdout.contains("via branch:"), "{stdout}");
    assert!(stdout.contains("via child_session:"), "{stdout}");
    assert!(stdout.contains("via shared_file:"), "{stdout}");
    assert!(!stdout.contains("FOREIGN_SECRET"), "{stdout}");

    // Verify scope=session does NOT attach cross-session or cross-repo 1-hop links.
    let session_scoped = search_json(
        &h,
        &[
            ("q", "hyperion_router_edge"),
            ("scope", "session"),
            ("agent_session_uuid", &parent_session.to_string()),
            ("search_mode", "lexical"),
        ],
    )
    .await;
    let scoped_results = session_scoped["results"].as_array().unwrap();
    assert!(!scoped_results.is_empty(), "{session_scoped:#}");
    for hit in scoped_results {
        assert!(
            hit.get("related_links").is_none(),
            "scope=session must not attach 1-hop related_links: {session_scoped:#}"
        );
    }

    // Verify archived-turn shared_file 1-hop links work on both source and destination ends
    // (using files_json after timeline_file_touches are purged) while still blocking foreign tenants.
    let archived_src = seed_empty_session(&pool, "sulion").await;
    let archived_dst = seed_empty_session(&pool, "sulion").await;
    let archived_foreign = Uuid::new_v4();
    sqlx::query("UPDATE claude_sessions SET purged_at = NOW() WHERE session_uuid = ANY($1)")
        .bind([archived_src, archived_dst])
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO claude_sessions (session_uuid, pty_session_id, agent, started_at, purged_at, owner_id) \
         VALUES ($1, $2, 'codex', $3, NOW(), $2)",
    )
    .bind(archived_foreign)
    .bind(foreign_pty)
    .bind(t0 + ChronoDuration::minutes(25))
    .execute(&pool)
    .await
    .unwrap();
    let files_json = json!([
        {"repo": "sulion", "path": "backend/src/archived_edge.rs", "kind": "edit", "write": true}
    ]);
    for (sess, turn_id, ts, prompt, md) in [
        (
            archived_src,
            100_i64,
            t0 + ChronoDuration::minutes(20),
            "Archived source turn for zephyr_archive_edge",
            "User: Archived source\nAssistant: Updated zephyr_archive_edge in archived_edge.rs.",
        ),
        (
            archived_dst,
            200_i64,
            t0 + ChronoDuration::minutes(22),
            "Visible archived peer edit",
            "User: Peer edit\nAssistant: Hardened archived_edge.rs error path.",
        ),
        (
            archived_foreign,
            300_i64,
            t0 + ChronoDuration::minutes(25),
            "FOREIGN_ARCHIVED_SECRET_WRITE",
            "User: Secret\nAssistant: FOREIGN_ARCHIVED_SECRET_WRITE",
        ),
    ] {
        sqlx::query(
            "INSERT INTO timeline_turns \
                (session_uuid, turn_id, turn_ord, is_sidechain_turn, preview, user_prompt_text, \
                 start_timestamp, end_timestamp, duration_ms, event_count, operation_count, thinking_count, \
                 markdown, files_json) \
             VALUES ($1, $2, 0, false, $3, $3, $4, $4, 0, 2, 0, 0, $5, $6)",
        )
        .bind(sess)
        .bind(turn_id)
        .bind(prompt)
        .bind(ts)
        .bind(md)
        .bind(&files_json)
        .execute(&pool)
        .await
        .unwrap();
    }

    let archived_resp = search_json(
        &h,
        &[
            ("q", "zephyr_archive_edge"),
            ("repo", "sulion"),
            ("search_mode", "lexical"),
        ],
    )
    .await;
    let archived_serialized = archived_resp.to_string();
    assert!(
        !archived_serialized.contains("FOREIGN_ARCHIVED_SECRET_WRITE")
            && !archived_serialized.contains(&archived_foreign.to_string()),
        "foreign archived shared_file turn leaked: {archived_resp:#}"
    );
    let archived_hit = &archived_resp["results"][0];
    assert_eq!(archived_hit["agent_session_uuid"], archived_src.to_string());
    let archived_links = archived_hit["related_links"]
        .as_array()
        .expect("archived source turn should surface archived destination shared_file link");
    assert!(
        archived_links.iter().any(|l| l["via"] == "shared_file"
            && l["agent_session_uuid"] == archived_dst.to_string()
            && l["turn_id"] == 200
            && l["file_path"] == "backend/src/archived_edge.rs"),
        "missing archived shared_file link: {archived_links:#?}"
    );
}
