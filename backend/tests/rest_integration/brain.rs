use super::*;
use reqwest::StatusCode;
use serde_json::Value;

async fn insert_source(pool: &db::Pool, session: Uuid, agent: &str, content: &str) {
    sqlx::query(
        "INSERT INTO claude_sessions (session_uuid, agent) VALUES ($1, $2) ON CONFLICT DO NOTHING",
    )
    .bind(session)
    .bind(agent)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO events (session_uuid, byte_offset, timestamp, kind, agent, speaker)
         VALUES ($1, 20, NOW(), 'user', $2, 'user')",
    )
    .bind(session)
    .bind(agent)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO event_blocks (session_uuid, byte_offset, ord, kind, text)
         VALUES ($1, 20, 0, 'text', $2)",
    )
    .bind(session)
    .bind(content)
    .execute(pool)
    .await
    .unwrap();
}

async fn response_json(response: reqwest::Response, expected: StatusCode) -> Value {
    let status = response.status();
    let body = response.text().await.unwrap();
    assert_eq!(status, expected, "{body}");
    serde_json::from_str(&body).unwrap()
}

#[tokio::test]
async fn knowledge_revisions_resolve_exact_sources_and_preserve_history() {
    let _ = tracing_subscriber::fmt().with_test_writer().try_init();
    let harness = Harness::new().await;
    let pool = &harness.state.pool;
    let agents = ["claude-code", "codex", "fugu", "antigravity"];
    let mut sources = Vec::new();
    for agent in agents {
        let session = Uuid::new_v4();
        insert_source(pool, session, agent, agent).await;
        sources.push(json!({
            "role": "support",
            "source": {"kind": "block", "session_uuid": session, "byte_offset": 20, "block_ordinal": 0}
        }));
    }
    sources.push(json!({
        "role": "motivation",
        "source": {"kind": "unavailable", "reason": "Predates transcript retention"}
    }));
    let url = format!("{}/brain/v1/memories", harness.base);
    let initial = json!({
        "kind": "lesson", "title": "Integration fixtures", "body": "Use isolated Postgres for fixtures",
        "authority": "observation", "confidence": 0.9, "evidence": sources
    });
    let created = response_json(
        harness
            .client
            .post(&url)
            .json(&initial)
            .send()
            .await
            .unwrap(),
        StatusCode::CREATED,
    )
    .await;
    assert_eq!(created["revision"], 1);
    for (index, agent) in agents.iter().enumerate() {
        assert_eq!(created["evidence"][index]["agent"], *agent);
        assert_eq!(created["evidence"][index]["availability"], "available");
        assert_eq!(created["evidence"][index]["content"]["text"], *agent);
    }
    assert_eq!(created["evidence"][4]["availability"], "unavailable");

    let archive_session: Uuid =
        serde_json::from_value(sources[0]["source"]["session_uuid"].clone()).unwrap();
    sulion::ingest::mark_projection_versions_current(pool)
        .await
        .unwrap();
    sulion::ingest::rebuild_session_projection(pool, archive_session)
        .await
        .unwrap();
    sqlx::query("UPDATE claude_sessions SET archived_at = NOW(), archive_key = 'fixture', archive_events = 1 WHERE session_uuid = $1")
        .bind(archive_session).execute(pool).await.unwrap();
    sulion::archive::purge::purge_session(pool, archive_session)
        .await
        .unwrap();

    let id = created["memory_id"].as_str().unwrap();
    let memory_url = format!("{url}/{id}");
    let correction = json!({
        "expected_revision": 1, "kind": "guidance", "title": "Database fixtures", "body": "Use isolated pgvector fixtures",
        "authority": "user", "mandatory": true, "change_reason": "Specify the required extension",
        "relations": [{"kind": "supersedes", "target_id": id, "target_revision": 1}]
    });
    let update = || harness.client.put(&memory_url).json(&correction).send();
    let (first, second) = tokio::join!(update(), update());
    let first = first.unwrap();
    let second = second.unwrap();
    let (updated, lost_race) = if first.status() == StatusCode::OK {
        (first, second)
    } else {
        (second, first)
    };
    let latest = response_json(updated, StatusCode::OK).await;
    assert_eq!(lost_race.status(), StatusCode::CONFLICT);
    assert_eq!(latest["revision"], 2);
    assert_eq!(latest["relations"][0]["target_revision"], 1);
    assert_eq!(latest["evidence"][0]["availability"], "archived");
    assert!(latest["evidence"][0]["content"].is_null());

    insert_source(pool, archive_session, agents[0], agents[0]).await;
    sqlx::query("UPDATE claude_sessions SET purged_at = NULL WHERE session_uuid = $1")
        .bind(archive_session)
        .execute(pool)
        .await
        .unwrap();
    let former = response_json(
        harness
            .client
            .get(format!("{memory_url}/revisions/1"))
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(former["title"], initial["title"]);
    assert_eq!(former["evidence"][0]["availability"], "available");
    assert_eq!(former["evidence"][0]["content"]["text"], agents[0]);

    sqlx::query("UPDATE event_blocks SET text = 'unrelated replacement' WHERE session_uuid = $1")
        .bind(archive_session)
        .execute(pool)
        .await
        .unwrap();
    let changed = response_json(
        harness.client.get(&memory_url).send().await.unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(changed["evidence"][0]["availability"], "changed");
    assert!(changed["evidence"][0]["content"].is_null());

    let matches = response_json(
        harness
            .client
            .get(&url)
            .query(&[("q", "pgvector"), ("authority", "user")])
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(matches.as_array().unwrap().len(), 1);
    assert_eq!(matches[0]["memory_id"], id);
    assert_eq!(matches[0]["mandatory"], true);
    let stale = response_json(
        harness
            .client
            .get(&url)
            .query(&[("q", "Postgres")])
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(stale, json!([]));
}

#[tokio::test]
async fn knowledge_scope_follows_repo_identity_and_cites_the_plan_audit_event() {
    let _ = tracing_subscriber::fmt().with_test_writer().try_init();
    let harness = Harness::new().await;
    let pool = &harness.state.pool;
    let plan = response_json(
        harness
            .client
            .post(format!("{}/api/repos/old-name/plans", harness.base))
            .json(&json!({"title": "Fixture plan", "phases": [{"title": "Exercise integration"}]}))
            .send()
            .await
            .unwrap(),
        StatusCode::CREATED,
    )
    .await;
    let plan_id: Uuid = serde_json::from_value(plan["id"].clone()).unwrap();
    let event_id: i64 = sqlx::query_scalar(
        "SELECT id FROM plan_events WHERE plan_id = $1 AND event_type = 'plan_created'",
    )
    .bind(plan_id)
    .fetch_one(pool)
    .await
    .unwrap();
    let repo_id: Uuid = sqlx::query_scalar(
        "INSERT INTO repo_runtime_state (repo_name, path) VALUES ('old-name', '/fixture') RETURNING repo_id",
    ).fetch_one(pool).await.unwrap();
    let url = format!("{}/brain/v1/memories", harness.base);
    let body = json!({
        "kind": "decision", "title": "Fixture ownership", "body": "Keep this decision in the owning repository",
        "authority": "project", "repository": "old-name",
        "evidence": [{"role": "support", "source": {"kind": "plan_event", "plan_id": plan_id, "event_id": event_id}}]
    });
    let memory = response_json(
        harness.client.post(&url).json(&body).send().await.unwrap(),
        StatusCode::CREATED,
    )
    .await;
    assert_eq!(memory["repository_id"], repo_id.to_string());
    assert_eq!(
        memory["evidence"][0]["content"]["event_type"],
        "plan_created"
    );
    sqlx::query("UPDATE repo_runtime_state SET repo_name = 'new-name' WHERE repo_id = $1")
        .bind(repo_id)
        .execute(pool)
        .await
        .unwrap();
    let found = response_json(
        harness
            .client
            .get(&url)
            .query(&[("repository", "new-name")])
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(found[0]["memory_id"], memory["memory_id"]);
    assert_eq!(found[0]["repository"], "new-name");
}

#[tokio::test]
async fn effective_knowledge_honors_authority_and_the_scope_of_an_exception() {
    let harness = Harness::new().await;
    let pool = &harness.state.pool;
    for name in ["first", "second"] {
        response_json(
            harness
                .client
                .post(format!("{}/api/repos", harness.base))
                .json(&json!({"name": name}))
                .send()
                .await
                .unwrap(),
            StatusCode::CREATED,
        )
        .await;
    }
    let collection = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO meta_repos (id, name, primary_repo_name) VALUES ($1, 'Fixture', 'first')",
    )
    .bind(collection)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO meta_repo_members (meta_repo_id, repo_name) VALUES ($1, 'first')")
        .bind(collection)
        .execute(pool)
        .await
        .unwrap();

    let url = format!("{}/brain/v1/memories", harness.base);
    let create = async |body: Value| {
        response_json(
            harness.client.post(&url).json(&body).send().await.unwrap(),
            StatusCode::CREATED,
        )
        .await
    };
    let general = create(json!({
        "kind": "guidance", "title": "Recover interrupted work", "body": "Recover work that would otherwise be lost.",
        "authority": "user", "mandatory": true,
    })).await;
    let target =
        || json!([{"kind": "supersedes", "target_id": general["memory_id"], "target_revision": 1}]);
    let inferred = create(json!({
        "kind": "guidance", "title": "Avoid recovery", "body": "Avoid recovery mechanisms everywhere.",
        "authority": "inference", "confidence": 1, "relations": target(),
    })).await;
    let exception = create(json!({
        "kind": "guidance", "title": "Use the existing retry", "body": "This operation already preserves work on retry.",
        "authority": "user", "mandatory": true, "repository": "first",
        "applicability": ["retry-safe"], "relations": target(),
    })).await;
    let group = create(json!({
        "kind": "guidance", "title": "Use collection fixtures", "body": "Use the supported fixtures in this collection.",
        "authority": "project", "mandatory": true, "collection_id": collection,
    })).await;

    let effective_url = format!("{}/brain/v1/effective", harness.base);
    let effective = async |body: Value| {
        response_json(
            harness
                .client
                .post(&effective_url)
                .json(&body)
                .send()
                .await
                .unwrap(),
            StatusCode::OK,
        )
        .await
    };
    let unrelated = effective(json!({"repository": "second", "q": "irrelevant"})).await;
    assert_eq!(unrelated["mandatory"].as_array().unwrap().len(), 1);
    assert_eq!(unrelated["mandatory"][0]["memory_id"], general["memory_id"]);
    assert_eq!(
        unrelated["mandatory"][0]["conflicts"][0]["memory_id"],
        inferred["memory_id"]
    );
    assert_eq!(unrelated["relevant"], json!([]));

    let scoped = effective(
        json!({"repository": "first", "applicability": ["retry-safe"], "q": "irrelevant"}),
    )
    .await;
    let ids = scoped["mandatory"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| &x["memory_id"])
        .collect::<Vec<_>>();
    assert_eq!(ids.len(), 2);
    assert!(ids.contains(&&exception["memory_id"]));
    assert!(ids.contains(&&group["memory_id"]));
    let different_task = effective(json!({"repository": "first"})).await;
    let ids = different_task["mandatory"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| &x["memory_id"])
        .collect::<Vec<_>>();
    assert_eq!(ids.len(), 2);
    assert!(ids.contains(&&general["memory_id"]));
    assert!(ids.contains(&&group["memory_id"]));

    // Non-mandatory memories with topic/applicability tags remain discoverable by
    // free-text recall when no explicit tags are passed, match partial overlapping
    // tags, and are excluded when explicit non-overlapping tags are passed.
    let tagged = create(json!({
        "kind": "decision",
        "title": "Agent-directed reflection",
        "body": "Reflection agents explore evidence via shared tools.",
        "authority": "observation",
        "repository": "first",
        "applicability": ["brain", "reflection", "architecture"]
    }))
    .await;

    let by_text = effective(json!({"repository": "first", "q": "architecture tools"})).await;
    let rel_ids = by_text["relevant"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| &x["memory_id"])
        .collect::<Vec<_>>();
    assert!(rel_ids.contains(&&tagged["memory_id"]));

    let by_partial_tag = effective(json!({
        "repository": "first",
        "applicability": ["brain"],
        "q": "reflection"
    }))
    .await;
    let rel_ids = by_partial_tag["relevant"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| &x["memory_id"])
        .collect::<Vec<_>>();
    assert!(rel_ids.contains(&&tagged["memory_id"]));

    let by_other_tag = effective(json!({
        "repository": "first",
        "applicability": ["unrelated"],
        "q": "reflection"
    }))
    .await;
    let rel_ids = by_other_tag["relevant"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| &x["memory_id"])
        .collect::<Vec<_>>();
    assert!(!rel_ids.contains(&&tagged["memory_id"]));
}

#[tokio::test]
async fn episodes_inquiries_historical_search_and_related_graph_work_together() {
    let harness = Harness::new().await;
    let pool = &harness.state.pool;

    response_json(
        harness
            .client
            .post(format!("{}/api/repos", harness.base))
            .json(&json!({"name": "brain-graph"}))
            .send()
            .await
            .unwrap(),
        StatusCode::CREATED,
    )
    .await;

    let session = Uuid::new_v4();
    insert_source(pool, session, "codex", "Initial failing approach").await;
    let plan = response_json(
        harness
            .client
            .post(format!("{}/api/repos/brain-graph/plans", harness.base))
            .json(&json!({"title": "Graph plan", "phases": [{"title": "Verify"}]}))
            .send()
            .await
            .unwrap(),
        StatusCode::CREATED,
    )
    .await;
    let plan_id: Uuid = serde_json::from_value(plan["id"].clone()).unwrap();
    let event_id: i64 = sqlx::query_scalar(
        "SELECT id FROM plan_events WHERE plan_id = $1 AND event_type = 'plan_created'",
    )
    .bind(plan_id)
    .fetch_one(pool)
    .await
    .unwrap();

    let deployment_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO dora_deployments (id, repo_name, source_key, revision, deployed_at, source_url, outcome, failed_at, rework)
         VALUES ($1, 'brain-graph', 'run-1', 'abc123', NOW() - interval '1 hour', 'https://ci.local/1', 'failed', NOW() - interval '30 minutes', true)",
    )
    .bind(deployment_id)
    .execute(pool)
    .await
    .unwrap();

    // 1. Create an episode citing a block + plan event, then extend it with a deployment outcome.
    let ep_url = format!("{}/brain/v1/episodes", harness.base);
    let created_ep = response_json(
        harness
            .client
            .post(&ep_url)
            .json(&json!({
                "title": "Deploy rollback episode",
                "summary": "Initial approach triggered a failed rollout",
                "repository": "brain-graph",
                "evidence": [
                    {"role": "support", "source": {"kind": "block", "session_uuid": session, "byte_offset": 20, "block_ordinal": 0}, "note": "Initial attempt"},
                    {"role": "motivation", "source": {"kind": "plan_event", "plan_id": plan_id, "event_id": event_id}}
                ]
            }))
            .send()
            .await
            .unwrap(),
        StatusCode::CREATED,
    )
    .await;
    let ep_id = created_ep["id"].as_str().unwrap();
    assert_eq!(created_ep["evidence"].as_array().unwrap().len(), 2);

    let updated_ep = response_json(
        harness
            .client
            .patch(format!("{ep_url}/{ep_id}"))
            .json(&json!({
                "state": "resolved",
                "append_evidence": [
                    {"role": "verification", "source": {"kind": "deployment", "deployment_id": deployment_id}, "note": "Observed failure"}
                ]
            }))
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(updated_ep["state"], "resolved");
    assert_eq!(updated_ep["evidence"].as_array().unwrap().len(), 3);
    assert_eq!(updated_ep["evidence"][2]["content"]["outcome"], "failed");

    // 2. Derive a memory from the episode with explicit temporal validity, then revise it.
    let mem_url = format!("{}/brain/v1/memories", harness.base);
    let t0 = Utc::now() - chrono::Duration::days(2);
    let t1 = Utc::now() - chrono::Duration::days(1);
    let m1 = response_json(
        harness
            .client
            .post(&mem_url)
            .json(&json!({
                "kind": "lesson",
                "title": "Check migration lock",
                "body": "Legacy timeout policy caused rollout failures",
                "authority": "observation",
                "repository": "brain-graph",
                "valid_from": t0,
                "valid_until": t1,
                "evidence": [{"role": "derivation", "source": {"kind": "episode", "episode_id": ep_id}}]
            }))
            .send()
            .await
            .unwrap(),
        StatusCode::CREATED,
    )
    .await;
    let m1_id = m1["memory_id"].as_str().unwrap();

    // Revise to rev 2 valid from t1 onward.
    let m1_v2 = response_json(
        harness
            .client
            .put(format!("{mem_url}/{m1_id}"))
            .json(&json!({
                "expected_revision": 1,
                "kind": "lesson",
                "title": "Check migration lock",
                "body": "Use concurrent indexes to avoid rollout lock contention",
                "authority": "observation",
                "repository": "brain-graph",
                "valid_from": t1
            }))
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(m1_v2["revision"], 2);

    // Historical valid_at search returns rev 1 when queried at t0 + 1h.
    let historical = response_json(
        harness
            .client
            .get(&mem_url)
            .query(&[
                ("q", "Legacy timeout"),
                ("valid_at", &(t0 + chrono::Duration::hours(1)).to_rfc3339()),
            ])
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(historical.as_array().unwrap().len(), 1);
    assert_eq!(historical[0]["revision"], 1);

    // Episode now lists derived_memories pointing at the head revision citing it.
    let fetched_ep = response_json(
        harness
            .client
            .get(format!("{ep_url}/{ep_id}"))
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(fetched_ep["derived_memories"].as_array().unwrap().len(), 1);
    assert_eq!(fetched_ep["derived_memories"][0]["memory_id"], m1_id);

    // 3. Link a second memory and inspect incoming/outgoing related edges.
    let m2 = response_json(
        harness
            .client
            .post(&mem_url)
            .json(&json!({
                "kind": "pattern",
                "title": "Zero-downtime index pattern",
                "body": "Always add CONCURRENTLY on large tables",
                "authority": "project",
                "repository": "brain-graph",
                "relations": [{"kind": "refines", "target_id": m1_id, "target_revision": 2}]
            }))
            .send()
            .await
            .unwrap(),
        StatusCode::CREATED,
    )
    .await;
    let related = response_json(
        harness
            .client
            .get(format!("{mem_url}/{m1_id}/related"))
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(related["incoming"].as_array().unwrap().len(), 1);
    assert_eq!(related["incoming"][0]["memory_id"], m2["memory_id"]);
    assert_eq!(related["incoming"][0]["kind"], "refines");

    // 4. Open and resolve an inquiry referencing the memory and deployment.
    let inq_url = format!("{}/brain/v1/inquiries", harness.base);
    let opened = response_json(
        harness
            .client
            .post(&inq_url)
            .json(&json!({
                "question": "Does CONCURRENTLY require no-transaction header in sqlx?",
                "context": "Checking migration runner contract",
                "priority": "high",
                "repository": "brain-graph",
                "evidence": [
                    {"role": "support", "source": {"kind": "memory", "memory_id": m1_id, "revision": 2}},
                    {"role": "motivation", "source": {"kind": "deployment", "deployment_id": deployment_id}}
                ]
            }))
            .send()
            .await
            .unwrap(),
        StatusCode::CREATED,
    )
    .await;
    let inq_id = opened["id"].as_str().unwrap();
    assert_eq!(opened["status"], "open");
    assert_eq!(opened["evidence"].as_array().unwrap().len(), 2);

    let resolved = response_json(
        harness
            .client
            .patch(format!("{inq_url}/{inq_id}"))
            .json(&json!({
                "status": "resolved",
                "resolution": "Yes, use -- no-transaction as in migration 0089",
                "resolved_memory_id": m2["memory_id"]
            }))
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(resolved["status"], "resolved");
    assert_eq!(resolved["resolved_memory_id"], m2["memory_id"]);
    assert!(!resolved["resolved_at"].is_null());
}

#[tokio::test]
async fn shared_brain_mcp_and_correlate_surface_leads_and_log_recall() {
    use sulion::brain::control::BrainControlRequest;
    use sulion::brain::mcp::BrainMcp;
    use sulion::brain::EffectiveQuery;
    use sulion::correlate::{self, ControlRequest};

    let harness = Harness::new().await;
    let pool = &harness.state.pool;

    response_json(
        harness
            .client
            .post(format!("{}/api/repos", harness.base))
            .json(&json!({"name": "shared-brain"}))
            .send()
            .await
            .unwrap(),
        StatusCode::CREATED,
    )
    .await;
    let repo_path: String =
        sqlx::query_scalar("SELECT path FROM repo_runtime_state WHERE repo_name = 'shared-brain'")
            .fetch_one(pool)
            .await
            .unwrap();

    // Insert a two-turn development session (turn 2 is a user follow-up with an error op).
    let dev_session = Uuid::new_v4();
    sqlx::query("INSERT INTO claude_sessions (session_uuid, agent) VALUES ($1, 'codex')")
        .bind(dev_session)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO agent_session_metadata (session_uuid, agent, cwd) VALUES ($1, 'codex', $2)",
    )
    .bind(dev_session)
    .bind(&repo_path)
    .execute(pool)
    .await
    .unwrap();
    for (offset, age_mins, text) in [
        (20i64, 90i32, "Initial implementation request"),
        (
            120i64,
            30i32,
            "Stop using runner-selected batches; let the agent explore with Brain tools",
        ),
    ] {
        sqlx::query(
            "INSERT INTO events (session_uuid, byte_offset, timestamp, kind, agent, speaker)
             VALUES ($1, $2, NOW() - make_interval(mins => $3), 'user', 'codex', 'user')",
        )
        .bind(dev_session)
        .bind(offset)
        .bind(age_mins)
        .execute(pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO event_blocks (session_uuid, byte_offset, ord, kind, text)
             VALUES ($1, $2, 0, 'text', $3)",
        )
        .bind(dev_session)
        .bind(offset)
        .bind(text)
        .execute(pool)
        .await
        .unwrap();
    }
    sulion::ingest::rebuild_session_projection(pool, dev_session)
        .await
        .unwrap();

    // Insert a cognition session that MUST be excluded from leads and activity search.
    let cog_session = Uuid::new_v4();
    insert_source(
        pool,
        cog_session,
        "claude-code",
        "Background cognition noise",
    )
    .await;
    sqlx::query("INSERT INTO agent_session_metadata (session_uuid, agent, cwd) VALUES ($1, 'claude-code', $2)")
        .bind(cog_session)
        .bind(&repo_path)
        .execute(pool)
        .await
        .unwrap();
    sulion::ingest::rebuild_session_projection(pool, cog_session)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO brain_cognition_sessions (session_uuid, job_id, kind) VALUES ($1, 7, 'reflection')",
    )
    .bind(cog_session)
    .execute(pool)
    .await
    .unwrap();

    // Mount the shared BrainMcp loopback server and drive it via real HTTP MCP calls.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (router, config) = BrainMcp::new(pool.clone(), "brain:reflection")
        .with_reflection_job(42)
        .into_loopback_router("/mcp", vec![addr.to_string()]);
    let shutdown = config.cancellation_token.clone().drop_guard();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    let mcp_url = format!("http://{addr}/mcp");
    let client = reqwest::Client::new();

    let init: Value = client
        .post(&mcp_url)
        .header("Accept", "application/json, text/event-stream")
        .json(&json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}}
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        init["result"]["capabilities"]["tools"].is_object(),
        "{init}"
    );

    let mcp_call = |id: u64, name: &str, args: Value| {
        let client = client.clone();
        let mcp_url = mcp_url.clone();
        let name = name.to_owned();
        async move {
            let resp = client
                .post(&mcp_url)
                .header("Accept", "application/json, text/event-stream")
                .header("MCP-Protocol-Version", "2025-11-25")
                .json(&json!({
                    "jsonrpc": "2.0", "id": id, "method": "tools/call",
                    "params": {"name": name, "arguments": args}
                }))
                .send()
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            let body: Value = resp.json().await.unwrap();
            assert_ne!(body["result"]["isError"], json!(true), "MCP error: {body}");
            body["result"]["structuredContent"].clone()
        }
    };

    // 1. Discover leads: finds dev follow-up turn 120 and excludes cognition session.
    let leads = mcp_call(
        2,
        "list_activity_leads",
        json!({"repository": "shared-brain"}),
    )
    .await;
    let followups = leads["user_followups"].as_array().unwrap();
    assert_eq!(followups.len(), 1);
    assert_eq!(followups[0]["session_uuid"], dev_session.to_string());
    assert_eq!(followups[0]["turn_id"], 120);

    // 2. Open the chosen turn and get its durable block locator.
    let opened = mcp_call(
        3,
        "open_turn",
        json!({"session_uuid": dev_session, "turn_id": 120}),
    )
    .await;
    let locator = opened["parts"][0]["locator"].clone();
    assert_eq!(locator["kind"], "block");

    // 3. Background reflection MCP must reject user/project authority or mandatory policy.
    let denied_resp = client
        .post(&mcp_url)
        .header("Accept", "application/json, text/event-stream")
        .header("MCP-Protocol-Version", "2025-11-25")
        .json(&json!({
            "jsonrpc": "2.0", "id": 40, "method": "tools/call",
            "params": {
                "name": "create_memory",
                "arguments": {
                    "kind": "guidance",
                    "title": "Should be rejected",
                    "body": "Background reflection must not mint mandatory user guidance.",
                    "authority": "user",
                    "mandatory": true,
                    "repository": "shared-brain",
                    "evidence": [{"role": "correction", "source": locator}]
                }
            }
        }))
        .send()
        .await
        .unwrap();
    let denied_body: Value = denied_resp.json().await.unwrap();
    assert_eq!(
        denied_body["result"]["isError"],
        json!(true),
        "{denied_body}"
    );

    // 4. Create an observation memory via reflection MCP citing that durable locator
    // (independent of review checkpoints!).
    let created = mcp_call(
        4,
        "create_memory",
        json!({
            "kind": "decision",
            "title": "Agent-directed Brain exploration",
            "body": "Reflection agents discover and open their own evidence through Brain tools.",
            "authority": "observation",
            "repository": "shared-brain",
            "evidence": [{"role": "correction", "source": locator}]
        }),
    )
    .await;
    assert_eq!(created["reflection_job_id"], 42);
    let mem_id = created["memory_id"].as_str().unwrap();

    // 4. Mark turn reviewed separately via mark_reviewed.
    let marked = mcp_call(
        5,
        "mark_reviewed",
        json!({"turns": [{"session_uuid": dev_session, "turn_id": 120}]}),
    )
    .await;
    assert_eq!(marked["marked_turns"], 1);
    drop(shutdown);

    // 5. Recall via correlate unix socket (exact path used by `sulion brain recall`) and verify recall log.
    let sock_dir = tempfile::tempdir().unwrap();
    let sock_path = sock_dir.path().join("correlate.sock");
    let sock_pool = pool.clone();
    let sock_path_bg = sock_path.clone();
    let server = tokio::spawn(async move {
        let _ = correlate::run(sock_pool, sock_path_bg).await;
    });
    for _ in 0..40 {
        if sock_path.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    let pty_id = insert_test_pty(pool, "shared-brain", Path::new(&repo_path)).await;
    sqlx::query("UPDATE pty_sessions SET current_session_uuid = $2 WHERE id = $1")
        .bind(pty_id)
        .bind(dev_session)
        .execute(pool)
        .await
        .unwrap();

    let resp = correlate::send_control(
        &sock_path,
        pty_id,
        ControlRequest::Brain(Box::new(BrainControlRequest::Recall {
            query: EffectiveQuery {
                q: Some("reflection".into()),
                ..Default::default()
            },
            use_pty_repo_default: true,
        })),
    )
    .await
    .unwrap();
    assert!(resp.ok, "{resp:?}");
    let data = resp.data.unwrap();
    assert_eq!(data["relevant"][0]["memory_id"], mem_id);
    let recall_event_id: Uuid = serde_json::from_value(data["recall_event_id"].clone()).unwrap();

    let logged: (Option<Uuid>, Option<Uuid>, i64) = sqlx::query_as(
        "SELECT e.pty_session_id, e.agent_session_uuid, count(r.memory_id)
         FROM brain_recall_events e
         JOIN brain_recall_event_revisions r ON r.recall_event_id = e.id
         WHERE e.id = $1
         GROUP BY e.id",
    )
    .bind(recall_event_id)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(logged, (Some(pty_id), Some(dev_session), 1));
    server.abort();
}

#[tokio::test]
async fn daily_reflection_runner_registers_cognition_session_and_persists_shared_tool_writes() {
    use std::os::unix::fs::PermissionsExt;
    use sulion::brain::reflection::{Reflection, ReflectionOptions};

    let harness = Harness::new().await;
    let pool = &harness.state.pool;

    response_json(
        harness
            .client
            .post(format!("{}/api/repos", harness.base))
            .json(&json!({"name": "reflect-repo"}))
            .send()
            .await
            .unwrap(),
        StatusCode::CREATED,
    )
    .await;
    let repo_path: String =
        sqlx::query_scalar("SELECT path FROM repo_runtime_state WHERE repo_name = 'reflect-repo'")
            .fetch_one(pool)
            .await
            .unwrap();

    // Seed a recent two-turn session, a historical session (16 days ago), a plan creation
    // event, and a failed deployment.
    let session = Uuid::new_v4();
    sqlx::query("INSERT INTO claude_sessions (session_uuid, agent) VALUES ($1, 'codex')")
        .bind(session)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO agent_session_metadata (session_uuid, agent, cwd) VALUES ($1, 'codex', $2)",
    )
    .bind(session)
    .bind(&repo_path)
    .execute(pool)
    .await
    .unwrap();
    for (offset, age_mins, text) in [
        (20i64, 120i32, "Build daily reflection"),
        (
            120i64,
            40i32,
            "Give reflection agents shared Brain tools instead of fixed batches",
        ),
    ] {
        sqlx::query(
            "INSERT INTO events (session_uuid, byte_offset, timestamp, kind, agent, speaker)
             VALUES ($1, $2, NOW() - make_interval(mins => $3), 'user', 'codex', 'user')",
        )
        .bind(session)
        .bind(offset)
        .bind(age_mins)
        .execute(pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO event_blocks (session_uuid, byte_offset, ord, kind, text)
             VALUES ($1, $2, 0, 'text', $3)",
        )
        .bind(session)
        .bind(offset)
        .bind(text)
        .execute(pool)
        .await
        .unwrap();
    }
    sulion::ingest::rebuild_session_projection(pool, session)
        .await
        .unwrap();

    let old_session = Uuid::new_v4();
    sqlx::query("INSERT INTO claude_sessions (session_uuid, agent) VALUES ($1, 'claude-code')")
        .bind(old_session)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO agent_session_metadata (session_uuid, agent, cwd) VALUES ($1, 'claude-code', $2)",
    )
    .bind(old_session)
    .bind(&repo_path)
    .execute(pool)
    .await
    .unwrap();
    for (offset, age_days, text) in [
        (20i64, 16i32, "Older architectural question"),
        (
            120i64,
            15i32,
            "Older user correction inside the 14-day backfill slice",
        ),
    ] {
        sqlx::query(
            "INSERT INTO events (session_uuid, byte_offset, timestamp, kind, agent, speaker)
             VALUES ($1, $2, NOW() - make_interval(days => $3), 'user', 'claude-code', 'user')",
        )
        .bind(old_session)
        .bind(offset)
        .bind(age_days)
        .execute(pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO event_blocks (session_uuid, byte_offset, ord, kind, text)
             VALUES ($1, $2, 0, 'text', $3)",
        )
        .bind(old_session)
        .bind(offset)
        .bind(text)
        .execute(pool)
        .await
        .unwrap();
    }
    sulion::ingest::rebuild_session_projection(pool, old_session)
        .await
        .unwrap();

    response_json(
        harness
            .client
            .post(format!("{}/api/repos/reflect-repo/plans", harness.base))
            .json(&json!({"title": "Brain reflect plan", "phases": [{"title": "Build tools"}]}))
            .send()
            .await
            .unwrap(),
        StatusCode::CREATED,
    )
    .await;
    sqlx::query(
        "INSERT INTO dora_deployments (id, repo_name, source_key, revision, deployed_at, source_url, outcome, failed_at, rework)
         VALUES ($1, 'reflect-repo', 'run-99', 'deadbeef', NOW() - interval '1 hour', 'https://ci.local/99', 'failed', NOW() - interval '30 minutes', true)",
    )
    .bind(Uuid::new_v4())
    .execute(pool)
    .await
    .unwrap();

    let agent_home = tempfile::tempdir().unwrap();
    let bin_dir = agent_home.path().join(".local/bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    let claude = bin_dir.join("claude");
    std::fs::write(&claude, include_str!("brain_reflection_fixture.py")).unwrap();
    std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o700)).unwrap();

    // Exercise the normal personal service scope, including the private MCP tools.
    let personal = db::scoped(pool, "personal").await.unwrap();
    let pool = &personal;
    let runner = Reflection::new(agent_home.path().into()).unwrap();
    let err = runner
        .run_now(
            pool,
            ReflectionOptions {
                repository: Some("reflect-repo".into()),
            },
        )
        .await
        .unwrap_err();
    assert!(
        err.to_string()
            .contains("requires an existing Claude subscription"),
        "{err:#}"
    );

    std::fs::File::create(agent_home.path().join("fixture-subscribed")).unwrap();
    let first = runner
        .run_now(
            pool,
            ReflectionOptions {
                repository: Some("reflect-repo".into()),
            },
        )
        .await
        .unwrap();
    assert_eq!(first.memories_written, 1);
    assert_eq!(first.episodes_written, 1);
    assert_eq!(first.inquiries_opened, 1);
    assert_eq!(first.turns_reviewed, 2);
    assert_eq!(first.plan_events_reviewed, 1);
    assert_eq!(first.deployments_reviewed, 1);
    assert!(first.backfill_complete);

    let first_brief = std::fs::read_to_string(agent_home.path().join("last-brief")).unwrap();
    assert!(first_brief.contains("Part 2 — Historical backfill slice"));

    let recorded_session =
        std::fs::read_to_string(agent_home.path().join("last-session-id")).unwrap();
    assert_eq!(recorded_session, first.cognition_session_uuid.to_string());
    let bots = db::scoped(pool, "sulion").await.unwrap();
    for (reader, expected) in [(pool, false), (&bots, true)] {
        let registered: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT FROM brain_cognition_sessions c JOIN claude_sessions USING(session_uuid)
             WHERE session_uuid = $1 AND job_id = $2)",
        )
        .bind(first.cognition_session_uuid)
        .bind(first.job_id)
        .fetch_one(reader)
        .await
        .unwrap();
        assert_eq!(registered, expected);
    }
    let jobs = sulion::brain::schedules::list_recent_jobs(pool, 10)
        .await
        .unwrap();
    let job = jobs.iter().find(|j| j.id == first.job_id).unwrap();
    assert_eq!(
        job.cognition_session_uuid,
        Some(first.cognition_session_uuid)
    );
    assert_eq!(job.cognition_kind.as_deref(), Some("reflection"));
    assert_eq!(job.memories_written, 1);

    let job_progress: (String, i64) =
        sqlx::query_as("SELECT status, progress_current FROM ingest_jobs WHERE id = $1")
            .bind(first.job_id)
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(job_progress, ("completed".to_owned(), 4));

    // Handled plan events and deployments no longer appear in unreviewed leads.
    let remaining_leads = sulion::brain::activity::list_leads(
        pool,
        sulion::brain::activity::LeadsQuery {
            repository: Some("reflect-repo".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(
        remaining_leads.user_followups.is_empty(),
        "remaining followups: {:?}",
        remaining_leads.user_followups
    );
    assert!(remaining_leads.plan_changes.is_empty());
    assert!(remaining_leads.deployments.is_empty());

    // Second run omits Part 2 (backfill already complete) and duplicates nothing.
    let second = runner
        .run_now(
            pool,
            ReflectionOptions {
                repository: Some("reflect-repo".into()),
            },
        )
        .await
        .unwrap();
    assert_eq!(second.memories_written, 0);
    assert_eq!(second.turns_reviewed, 0);
    assert_eq!(second.plan_events_reviewed, 0);
    assert_eq!(second.deployments_reviewed, 0);
    assert!(second.backfill_complete);
    let second_brief = std::fs::read_to_string(agent_home.path().join("last-brief")).unwrap();
    assert!(!second_brief.contains("Part 2 — Historical backfill slice"));
}

#[tokio::test]
async fn brain_completion_observations_schedules_effectiveness_and_harness_files() {
    use sulion::brain::observations::{self, ObservationKind, RecordObservationInput};

    let harness = Harness::new().await;
    let pool = &harness.state.pool;

    // Create a repo on the loopback node so harness-files API can discover & write it.
    response_json(
        harness
            .client
            .post(format!("{}/api/repos", harness.base))
            .json(&json!({"name": "brain-ui-repo"}))
            .send()
            .await
            .unwrap(),
        StatusCode::CREATED,
    )
    .await;

    // 1. Record a repository_observation and cite it as verified evidence on a memory.
    let obs = observations::record(
        pool,
        RecordObservationInput {
            kind: ObservationKind::RepositoryObservation,
            repository: Some("brain-ui-repo".to_owned()),
            commit_sha: Some("1176ac8a9af1598dec30b08022ec02563c0e4fc4".to_owned()),
            dirty: false,
            file_path: Some("clippy.toml".to_owned()),
            command: None,
            exit_code: None,
            summary: "Verified cognitive-complexity-threshold = 25".to_owned(),
            output_excerpt: "cognitive-complexity-threshold = 25".to_owned(),
            inquiry_id: None,
        },
        None,
    )
    .await
    .unwrap();

    let created = response_json(
        harness
            .client
            .post(format!("{}/brain/v1/memories", harness.base))
            .json(&json!({
                "kind": "fact",
                "title": "Clippy threshold is 25",
                "body": "Confirmed in clippy.toml.",
                "authority": "observation",
                "repository": "brain-ui-repo",
                "applicability": ["rust", "clippy"],
                "evidence": [{
                    "role": "verification",
                    "source": {"kind": "repository_observation", "observation_id": obs.id}
                }]
            }))
            .send()
            .await
            .unwrap(),
        StatusCode::CREATED,
    )
    .await;
    assert_eq!(
        created["evidence"][0]["source_kind"],
        "repository_observation"
    );
    assert_eq!(created["evidence"][0]["availability"], "available");
    assert_eq!(
        created["evidence"][0]["content"]["file_path"],
        "clippy.toml"
    );
    let mem_id = created["memory_id"].as_str().unwrap();

    // 2. Record recall feedback and verify /brain/v1/effectiveness + /brain/v1/overview.
    response_json(
        harness
            .client
            .post(format!("{}/brain/v1/feedback", harness.base))
            .json(&json!({
                "memory_id": mem_id,
                "verdict": "helpful",
                "note": "Prevented unnecessary refactoring"
            }))
            .send()
            .await
            .unwrap(),
        StatusCode::CREATED,
    )
    .await;

    let overview = response_json(
        harness
            .client
            .get(format!("{}/brain/v1/overview", harness.base))
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(overview["counts"]["active_memories"], 1);
    assert_eq!(overview["counts"]["observations_count"], 1);
    assert_eq!(overview["effectiveness"]["helpful_verdicts"], 1);
    assert_eq!(overview["schedules"].as_array().unwrap().len(), 4);

    // 3. Pause + trigger a cognition schedule via REST API.
    let paused = response_json(
        harness
            .client
            .put(format!("{}/brain/v1/schedules/synthesis", harness.base))
            .json(&json!({"paused": true, "cadence_hours": 72}))
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(paused["paused"], true);
    assert_eq!(paused["cadence_hours"], 72);

    let triggered = response_json(
        harness
            .client
            .post(format!("{}/brain/v1/jobs/reflection/run", harness.base))
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    assert!(!triggered["trigger_requested_at"].is_null());

    // 4. Write, import, and publish native harness instruction files via dev-node proxy.
    let written = response_json(
        harness
            .client
            .put(format!("{}/brain/v1/harness-files", harness.base))
            .json(&json!({
                "scope": "repository",
                "repo_name": "brain-ui-repo",
                "relative_path": "AGENTS.md",
                "content": "# Repo guidance\nAlways run make ci.\n"
            }))
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(written["display_path"], "brain-ui-repo/AGENTS.md");

    let imported = response_json(
        harness
            .client
            .post(format!("{}/brain/v1/harness-files/import", harness.base))
            .json(&json!({
                "scope": "repository",
                "repo_name": "brain-ui-repo",
                "relative_path": "AGENTS.md",
                "harness": "shared",
                "title": "Run make ci",
                "body": "Always run make ci.",
                "mandatory": true
            }))
            .send()
            .await
            .unwrap(),
        StatusCode::CREATED,
    )
    .await;
    assert_eq!(imported["mandatory"], true);
    assert_eq!(imported["authority"], "project");

    let published = response_json(
        harness
            .client
            .post(format!("{}/brain/v1/harness-files/publish", harness.base))
            .json(&json!({
                "memory_id": mem_id,
                "scope": "repository",
                "repo_name": "brain-ui-repo",
                "relative_path": "AGENTS.md"
            }))
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    assert!(published["bytes"].as_u64().unwrap() > 40);

    let files = response_json(
        harness
            .client
            .get(format!(
                "{}/brain/v1/harness-files?repo=brain-ui-repo&include_content=true",
                harness.base
            ))
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    let agents_md = files
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["display_path"] == "brain-ui-repo/AGENTS.md")
        .unwrap();
    assert!(agents_md["content"]
        .as_str()
        .unwrap()
        .contains("Clippy threshold is 25"));
    assert!(agents_md["links"].as_array().unwrap().len() >= 2);
}

#[tokio::test]
async fn brain_quality_dedup_derived_synthesis_and_ci_status_query() {
    use sulion::brain::observations::{query_repo_ci_status, RepoCiStatusQuery};
    use sulion::brain::{
        self, effective_knowledge, Authority, EffectiveQuery, KnowledgeKind, KnowledgeState,
        Relation, RelationKind, RevisionInput,
    };

    let harness = Harness::new().await;
    let pool = &harness.state.pool;

    for repo in ["repo-alpha", "repo-beta"] {
        response_json(
            harness
                .client
                .post(format!("{}/api/repos", harness.base))
                .json(&json!({"name": repo}))
                .send()
                .await
                .unwrap(),
            StatusCode::CREATED,
        )
        .await;
    }

    // Seed CI status and a DORA deployment for repo-alpha and confirm query_repo_ci_status reads them.
    sqlx::query(
        "UPDATE repo_runtime_state
            SET ci_state = 'succeeded',
                ci_branch = 'main',
                ci_run_url = 'https://github.com/chris-arsenault/repo-alpha/actions/runs/555',
                ci_run_updated_at = NOW(),
                ci_checked_at = NOW()
          WHERE repo_name = 'repo-alpha'",
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO dora_deployments (id, repo_name, source_key, revision, deployed_at, source_url, outcome)
         VALUES ($1, 'repo-alpha', 'run-555', 'abc1234', NOW(), 'https://github.com/chris-arsenault/repo-alpha/actions/runs/555', 'healthy')",
    )
    .bind(Uuid::new_v4())
    .execute(pool)
    .await
    .unwrap();

    let ci_status = query_repo_ci_status(
        pool,
        &RepoCiStatusQuery {
            repository: Some("repo-alpha".into()),
            limit: Some(5),
        },
    )
    .await
    .unwrap();
    assert_eq!(ci_status.repositories.len(), 1);
    assert_eq!(
        ci_status.repositories[0].ci_state.as_deref(),
        Some("succeeded")
    );
    assert_eq!(ci_status.deployments.len(), 1);
    assert_eq!(ci_status.deployments[0].outcome, "healthy");

    // Seed a repo-alpha memory and a global synthesized memory derived_from it.
    let repo_mem = brain::save(
        pool,
        Uuid::new_v4(),
        None,
        RevisionInput {
            kind: KnowledgeKind::Guidance,
            title: "Alpha deploys only via CI".into(),
            body: "Always deploy repo-alpha through GitHub Actions CI.".into(),
            authority: Authority::User,
            mandatory: true,
            confidence: Some(0.95),
            repository: Some("repo-alpha".into()),
            collection_id: None,
            applicability: vec![],
            state: KnowledgeState::Active,
            valid_from: None,
            valid_until: None,
            change_reason: None,
            evidence: None,
            relations: None,
        },
        "user",
    )
    .await
    .unwrap();

    let synth_mem = brain::save(
        pool,
        Uuid::new_v4(),
        None,
        RevisionInput {
            kind: KnowledgeKind::Pattern,
            title: "Cross-repo: deploy through CI".into(),
            body: "Deploy all repos through CI rather than local apply.".into(),
            authority: Authority::Inference,
            mandatory: false,
            confidence: Some(0.85),
            repository: None,
            collection_id: None,
            applicability: vec!["ci".into()],
            state: KnowledgeState::Active,
            valid_from: None,
            valid_until: None,
            change_reason: None,
            evidence: None,
            relations: Some(vec![Relation {
                kind: RelationKind::DerivedFrom,
                target_id: repo_mem.revision.memory_id,
                target_revision: repo_mem.revision.revision,
            }]),
        },
        "brain:synthesis",
    )
    .await
    .unwrap();

    // In repo-alpha, repo_mem is in mandatory and synth_mem is deduplicated from relevant.
    let alpha_recall = effective_knowledge(
        pool,
        EffectiveQuery {
            repository: Some("repo-alpha".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(alpha_recall
        .mandatory
        .iter()
        .any(|m| m.knowledge.memory_id == repo_mem.revision.memory_id));
    assert!(
        !alpha_recall
            .relevant
            .iter()
            .any(|m| m.knowledge.memory_id == synth_mem.revision.memory_id),
        "global synthesis derived_from an already-recalled repo memory should be deduplicated"
    );

    // In repo-beta, repo_mem is out of scope, so synth_mem surfaces normally!
    let beta_recall = effective_knowledge(
        pool,
        EffectiveQuery {
            repository: Some("repo-beta".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(beta_recall
        .relevant
        .iter()
        .any(|m| m.knowledge.memory_id == synth_mem.revision.memory_id));
}
