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
}
