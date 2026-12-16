#![cfg(feature = "integration-tests")]

//! Integration tests that require a live Postgres.
//!
//! Run via `make test-rust-integration`, or point `SULION_TEST_DB`
//! at an existing Postgres and invoke
//! `cargo test --release --features integration-tests --test db_integration -- --test-threads=1`.

use sulion::db;

fn test_db_url() -> Option<String> {
    std::env::var("SULION_TEST_DB").ok()
}

async fn reset_schema(pool: &db::Pool) {
    // Migration tests need a true clean-room schema so newly added tables
    // cannot survive between runs and mask drift in the reset list itself.
    sqlx::query("DROP SCHEMA public CASCADE")
        .execute(pool)
        .await
        .expect("drop schema failed");
    sqlx::query("CREATE SCHEMA public")
        .execute(pool)
        .await
        .expect("create schema failed");
}

#[tokio::test]
async fn migrations_apply_on_empty_db() {
    let Some(url) = test_db_url() else {
        eprintln!("skipping: SULION_TEST_DB not set");
        return;
    };
    let pool = db::connect(&url).await.expect("connect");
    reset_schema(&pool).await;
    db::run_migrations(&pool).await.expect("migrate");
    db::ping(&pool).await.expect("ping");

    let tables: Vec<(String,)> = sqlx::query_as(
        "SELECT table_name FROM information_schema.tables \
         WHERE table_schema = 'public' AND table_type = 'BASE TABLE' \
         ORDER BY table_name",
    )
    .fetch_all(&pool)
    .await
    .expect("list");
    let names: Vec<String> = tables.into_iter().map(|(n,)| n).collect();
    for expected in [
        "claude_sessions",
        "code_files",
        "code_imports",
        "code_index_jobs",
        "code_references",
        "code_roots",
        "code_symbols",
        "dev_nodes",
        "events",
        "event_blocks",
        "ingester_state",
        "pty_sessions",
        "repos",
        "retrieval_embedding_backfills",
        "retrieval_embedding_sources",
        "retrieval_embeddings",
        "timeline_child_links",
        "timeline_file_touches",
        "timeline_items",
        "timeline_operations",
        "timeline_turns",
        "tool_category_rules",
    ] {
        assert!(
            names.iter().any(|n| n == expected),
            "table {expected} missing; got {names:?}"
        );
    }
    assert!(
        !names
            .iter()
            .any(|name| name == "dev_node_enrollment_tokens"),
        "legacy node enrollment token table still exists"
    );
}

#[tokio::test]
async fn migrations_are_idempotent() {
    let Some(url) = test_db_url() else {
        eprintln!("skipping: SULION_TEST_DB not set");
        return;
    };
    let pool = db::connect(&url).await.expect("connect");
    reset_schema(&pool).await;
    db::run_migrations(&pool).await.expect("first migrate");
    db::run_migrations(&pool).await.expect("second migrate");
}

#[tokio::test]
async fn migration_wait_returns_after_backend_migrations_apply() {
    let Some(url) = test_db_url() else {
        eprintln!("skipping: SULION_TEST_DB not set");
        return;
    };
    let pool = db::connect(&url).await.expect("connect");
    reset_schema(&pool).await;
    db::run_migrations(&pool).await.expect("migrate");

    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        db::wait_for_migrations(&pool, "test-service"),
    )
    .await
    .expect("wait timed out")
    .expect("wait failed");
}

#[tokio::test]
async fn tenant_visibility_survives_normal_ingest_and_replay() -> anyhow::Result<()> {
    use serde_json::json;
    use sulion::{
        ingest::{Ingester, IngesterConfig},
        tenant,
    };
    use uuid::Uuid;
    let Some(url) = test_db_url() else {
        return Ok(());
    };
    let storage = db::connect(&url).await?;
    reset_schema(&storage).await;
    db::run_migrations(&storage).await?;
    sqlx::raw_sql("INSERT INTO tenants VALUES ('team'),('resident');
        INSERT INTO tenant_members(tenant_id,member,controller) VALUES ('team','pm',true),('team','engine',false),('resident','eve',true)").execute(&storage).await?;
    let human = db::scoped(&storage, "personal").await?;
    let team = db::scoped(&storage, "team").await?;
    let resident = db::scoped(&storage, "resident").await?;
    assert!(db::scoped(&storage, "unknown").await.is_err());
    let key = |name: &'static str| async {
        sqlx::query_scalar::<_, Uuid>("SELECT identity FROM public.tenant_members WHERE member=$1")
            .bind(name.to_owned())
            .fetch_one(&storage)
            .await
    };
    let pm = key("pm").await?;
    let engine = key("engine").await?;
    let eve = key("eve").await?;
    let added = tenant::dispatch(&human, pm, json!({"op":"add","member":"engine"})).await?;
    assert_eq!(added["identity"], json!(engine));
    let run = tenant::dispatch(
        &human,
        pm,
        json!({"op":"begin","member":"engine","cwd":"/example/work","model":"astra"}),
    )
    .await?;
    assert!(
        tenant::dispatch(&human, eve, json!({"op":"observe","id":run["id"]}))
            .await
            .is_err()
    );
    // The directory isn't an ownership key or a scheduling restriction.
    let parallel = tenant::dispatch(
        &human,
        eve,
        json!({"op":"begin","member":"eve","cwd":"/example/work","model":"sonnet"}),
    )
    .await?;
    assert!(tenant::dispatch(
        &human,
        pm,
        json!({"op":"finish","id":parallel["id"],"status":"aborted"})
    )
    .await
    .is_err());
    tenant::dispatch(
        &human,
        eve,
        json!({"op":"finish","id":parallel["id"],"status":"completed"}),
    )
    .await?;
    // Neither a failed cross-tenant request nor a successful one can change
    // the personal pool's visibility after the transaction ends.
    let visible: i64 = sqlx::query_scalar("SELECT count(*) FROM tenant_runs")
        .fetch_one(&human)
        .await?;
    assert_eq!(visible, 0);
    let files = tempfile::tempdir()?;
    let base = files.path();
    let root = Uuid::new_v4();
    let ordinary = Uuid::new_v4();
    let child = Uuid::new_v4();
    for (session, cwd, parent) in [
        (root, "/example/work", None),
        (ordinary, "/example/work", None),
        (child, "/different", Some(root)),
    ] {
        let meta = json!({"type":"session_meta","timestamp":chrono::Utc::now(),"payload":{"id":session,"cwd":cwd,"forked_from_id":parent}});
        let msg = json!({"type":"event_msg","timestamp":chrono::Utc::now(),"payload":{"type":"user_message","message":"marker"}});
        std::fs::write(
            base.join(format!("rollout-2026-12-16T00-00-00-{session}.jsonl")),
            format!("{meta}\n{msg}\n"),
        )?;
    }
    let cfg = IngesterConfig::new(base.join("no-claude")).with_codex_sessions_dir(base.to_owned());
    Ingester::new().tick(&storage, &cfg).await?;
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM events")
            .fetch_one(&human)
            .await?,
        0
    );
    // A normal human correlation can resolve the same checkout independently.
    let pty = Uuid::new_v4();
    sqlx::query("INSERT INTO pty_sessions(id,repo,working_dir,state) VALUES($1,'example','/example/work','live')").bind(pty).execute(&human).await?;
    sulion::correlate::apply(
        &human,
        &sulion::correlate::CorrelateMsg {
            pty_id: pty,
            session_uuid: ordinary,
            agent: "codex".into(),
        },
    )
    .await?;
    let bind = json!({"op":"bind","agent":"codex","session":root,"id":run["id"]});
    assert!(tenant::dispatch(&human, eve, bind.clone()).await.is_err());
    tenant::dispatch(&human, pm, bind.clone()).await?;
    tenant::dispatch(&human, pm, bind).await?;
    assert!(sulion::correlate::apply(
        &human,
        &sulion::correlate::CorrelateMsg {
            pty_id: pty,
            session_uuid: root,
            agent: "codex".into(),
        },
    )
    .await
    .is_err());
    let current: Uuid =
        sqlx::query_scalar("SELECT current_session_uuid FROM pty_sessions WHERE id=$1")
            .bind(pty)
            .fetch_one(&human)
            .await?;
    assert_eq!(current, ordinary);
    let claude = Uuid::new_v4();
    let unbound = Uuid::new_v4();
    let dir = base.join("no-claude/example");
    std::fs::create_dir_all(&dir)?;
    for session in [claude, unbound] {
        let line = json!({"sessionId":session,"type":"user","cwd":"/a/different/directory","timestamp":"2000-01-01T00:00:00Z","uuid":Uuid::new_v4(),"message":{"role":"user","content":"tenant-only"}});
        std::fs::write(dir.join(format!("{session}.jsonl")), format!("{line}\n"))?;
    }
    tenant::dispatch(
        &human,
        pm,
        json!({"op":"bind","agent":"claude","session":claude,"id":run["id"]}),
    )
    .await?;
    tenant::dispatch(
        &human,
        pm,
        json!({"op":"finish","id":run["id"],"status":"interrupted"}),
    )
    .await?;
    assert!(tenant::dispatch(
        &human,
        run["id"].as_str().unwrap().parse()?,
        json!({"op":"who"})
    )
    .await
    .is_err());
    for _ in 0..2 {
        Ingester::new().tick(&storage, &cfg).await?;
    }
    for _ in 0..2 {
        for (pool, n) in [(&human, 1), (&team, 3), (&resident, 0)] {
            let count: i64 = sqlx::query_scalar("SELECT count(distinct session_uuid) FROM events")
                .fetch_one(pool)
                .await?;
            assert_eq!(count, n);
        }
        for table in [
            "claude_sessions",
            "events",
            "event_blocks",
            "timeline_turns",
            "ingester_state",
            "agent_session_metadata",
            "retrieval_embedding_sources",
            "brain_canonical_blocks",
            "agent_model_usage_daily",
            "notifications",
            "retrieval_embeddings",
            "session_topics",
            "closed_topic_sessions",
        ] {
            let count: i64 = sqlx::query_scalar(&format!(
                "SELECT count(*) FROM {table} WHERE session_uuid=$1 OR session_uuid=$2"
            ))
            .bind(root)
            .bind(child)
            .fetch_one(&human)
            .await?;
            assert_eq!(count, 0, "leak in {table}");
        }
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM events WHERE session_uuid=$1")
                .bind(unbound)
                .fetch_one(&human)
                .await?,
            0
        );
        assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM events e JOIN claude_sessions s USING(session_uuid) WHERE e.session_uuid=$1 AND s.tenant_id IS NULL").bind(unbound).fetch_one(&storage).await?,1);
        let eligible = sulion::archive::export::eligible_sessions(&human, 0).await?;
        assert!(eligible.iter().all(|r| r.session_uuid == ordinary));
        sulion::ingest::rebuild_ingest_derivatives(&team).await?;
        sulion::ingest::rebuild_ingest_derivatives(&human).await?;
        for (pool, expected) in [(&human, 0), (&team, 1)] {
            let hits: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM timeline_turns WHERE concat_ws(' ',user_prompt_text,markdown) LIKE '%tenant-only%'"
            ).fetch_one(pool).await?;
            assert_eq!(hits, expected);
        }
    }
    assert!(
        tenant::dispatch(&human, Uuid::new_v4(), json!({"op":"messages"}))
            .await
            .is_err()
    );
    let msg =
        tenant::dispatch(&human, pm, json!({"op":"send","to":"engine","body":"test"})).await?;
    let restarted = db::scoped(&storage, "personal").await?;
    let inbox =
        tenant::dispatch(&restarted, engine, json!({"op":"messages","unread":true})).await?;
    assert_eq!(inbox[0]["id"], msg["id"]);
    let reply = tenant::dispatch(
        &human,
        engine,
        json!({"op":"send","to":"pm","reply":msg["id"],"body":"ok"}),
    )
    .await?;
    assert_eq!(reply["thread"], msg["thread"]);
    assert!(
        tenant::dispatch(&human, eve, json!({"op":"read","id":msg["id"]}))
            .await
            .is_err()
    );
    let send = json!({"op":"send","tenant":"resident","to":"eve","body":"a sound"});
    assert!(tenant::dispatch(&human, pm, send.clone()).await.is_err());
    tenant::dispatch(
        &human,
        eve,
        json!({"op":"allow","fromTenant":"team","from":"pm","to":"eve"}),
    )
    .await?;
    tenant::dispatch(&human, pm, send).await?;
    assert_eq!(
        tenant::dispatch(&human, eve, json!({"op":"messages"}))
            .await?
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let plan=tenant::dispatch(&human,pm,json!({"op":"createPlan","plan":{"repo_name":"example","title":"goal","phases":[{"title":"work"}]}})).await?;
    assert!(
        tenant::dispatch(&human, eve, json!({"op":"plan","id":plan["id"]}))
            .await
            .is_err()
    );
    assert!(sulion::plans::list_open_summaries(&human).await?.is_empty());
    Ok(())
}
