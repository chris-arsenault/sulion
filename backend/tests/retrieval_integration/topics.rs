use super::*;
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use sulion::ingest::{Ingester, IngesterConfig};
use sulion::session_topics;

fn classifier() -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join(".local/bin/claude");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, r#"#!/usr/bin/python3
import sys,json
args=sys.argv
if "auth" in args:
    print(json.dumps(dict(loggedIn=True,authMethod="claude.ai",apiProvider="firstParty",subscriptionType="max")))
else:
    assert "-p" in args and "--restricted" in args
    assert args.count("--model")==1 and args[args.index("--model")+1]=="sonnet"
    assert "--no-session-persistence" in args and "--strict-mcp-config" in args
    assert args[args.index("--tools")+1]==""
    assert "outcomes" in args[args.index("--system-prompt")+1]
    turns=json.load(sys.stdin)["turns"]
    assert [t["turn"] for t in turns]==list(range(1,len(turns)+1))
    assert turns[0]["prompt"]=="Check unauthorized access"
    print(json.dumps([
      dict(first_turn=1,subject="Investigation of a possible security breach"),
      dict(first_turn=3,subject="Design of semantic retrieval"),
      dict(first_turn=4,subject="Security breaches involving CI credentials")
    ]))
"#).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    home
}

async fn get(h: &Harness, path: &str) -> serde_json::Value {
    let response = h
        .auth(h.client.get(format!("{}{path}", h.base)))
        .send()
        .await
        .unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    assert!(status.is_success(), "{status} {text}");
    serde_json::from_str(&text).unwrap()
}

fn append(file: &mut fs::File, prompt: &str) {
    writeln!(
        file,
        "{}",
        json!({"type":"user", "timestamp":"2026-03-01T01:00:00Z",
        "uuid":Uuid::new_v4(), "message":{"role":"user","content":prompt}})
    )
    .unwrap();
}

async fn settle(pool: &db::Pool, cfg: &IngesterConfig) {
    sqlx::query("UPDATE ingester_state SET updated_at = now() - interval '2 minutes'")
        .execute(pool)
        .await
        .unwrap();
    Ingester::new().tick(pool, cfg).await.unwrap();
}

#[tokio::test]
async fn closed_conversations_are_discoverable_by_topic_and_resume_invalidates_the_index() {
    let pool = fresh_pool().await;
    let home = classifier();
    let root = tempfile::tempdir().unwrap();
    let cfg = IngesterConfig::new(root.path().to_owned());
    let session = Uuid::new_v4();
    let pty = Uuid::new_v4();
    let run = || session_topics::run_once(&pool, home.path().to_owned());
    let mut file = fs::File::create(root.path().join(format!("{session}.jsonl"))).unwrap();
    for prompt in [
        "Check unauthorized access",
        "Which systems?",
        "Discuss embeddings",
        "Check leaked tokens",
    ] {
        append(&mut file, prompt);
    }
    sqlx::query(
        "INSERT INTO pty_sessions (id,repo,working_dir,state,current_session_uuid)
                 VALUES ($1,'alpha','/tmp','live',$2)",
    )
    .bind(pty)
    .bind(session)
    .execute(&pool)
    .await
    .unwrap();
    Ingester::new().tick(&pool, &cfg).await.unwrap();
    settle(&pool, &cfg).await;
    assert!(!run().await.unwrap());
    sqlx::query("UPDATE pty_sessions SET state='dead',ended_at=now()")
        .execute(&pool)
        .await
        .unwrap();
    settle(&pool, &cfg).await;
    assert!(!run().await.unwrap(), "still within quiet period");
    sqlx::query("UPDATE pty_sessions SET ended_at=now()-interval '2 minutes'")
        .execute(&pool)
        .await
        .unwrap();
    settle(&pool, &cfg).await;
    sqlx::query("UPDATE timeline_session_state SET projected_through=-1")
        .execute(&pool)
        .await
        .unwrap();
    assert!(!run().await.unwrap(), "timeline behind");
    sqlx::query(
        "UPDATE timeline_session_state SET projected_through=(SELECT max(byte_offset) FROM events)",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert!(run().await.unwrap());
    assert!(!run().await.unwrap(), "already summarized");
    let h = Harness::new_with_config(
        pool.clone(),
        retrieval::RetrievalConfig {
            listen: "127.0.0.1:0".parse().unwrap(),
            db_url: String::new(),
            token: "test-token".into(),
            embedding_service_url: start_embedding_server().await,
            embedding_model: "test-embed".into(),
            embedding_dimensions: 768,
            embedding_batch_size: 8,
            embedding_max_chars: 6000,
            embedding_chunk_max: 10,
            semantic_min_score: 0.5,
            background_index_seconds: None,
        },
    )
    .await;
    let query = "/v1/search?repo=alpha&q=security+breaches&search_mode=lexical&include=topics";
    let hits = get(&h, query).await;
    assert_eq!(hits["results"].as_array().unwrap().len(), 1);
    let matched = &hits["results"][0];
    assert_eq!(matched["source_kind"], "session_topics");
    assert_eq!(matched["agent_session_uuid"], session.to_string());
    let ranges = matched["topics"].as_array().unwrap();
    assert_eq!(ranges.len(), 2);
    assert_eq!(ranges[0]["first_turn"], 1);
    assert_eq!(ranges[0]["last_turn"], 2);
    assert_eq!(ranges[1]["first_turn"], 4);
    let id = &ranges[0]["turn_ids"][1];
    assert!(id.as_i64().unwrap() > 2);
    let turn = get(
        &h,
        &format!("/v1/turns?agent_session_uuid={session}&turn_id={id}"),
    )
    .await;
    assert!(turn["markdown"]
        .as_str()
        .unwrap()
        .contains("Which systems?"));
    assert_eq!(
        get(&h, "/v1/sessions?repo=alpha").await[0]["topics"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    assert_eq!(
        get(&h, &query.replace("alpha", "beta")).await["results"],
        json!([])
    );
    assert_eq!(
        get(&h, &query.replace("&include=topics", "")).await["results"][0]["source_kind"],
        "session_topics"
    );
    assert_eq!(
        get(&h, &query.replace("topics", "user-only")).await["results"],
        json!([])
    );
    retrieval::run_indexer_once_for_tests(&h.state, 20)
        .await
        .unwrap();
    let semantic = get(
        &h,
        "/v1/search?scope=all&include=topics&q=semantic+retrieval+model&search_mode=semantic",
    )
    .await;
    assert_eq!(semantic["results"][0]["topics"][0]["first_turn"], 3);
    assert_eq!(
        semantic["results"][0]["topics"].as_array().unwrap().len(),
        1
    );

    // Late writes suppress old subjects even when there's no complete new event.
    write!(file, " ").unwrap();
    settle(&pool, &cfg).await;
    assert_eq!(get(&h, query).await["results"], json!([]));
    assert!(!run().await.unwrap());
    append(&mut file, "What about deployment keys?");
    Ingester::new().tick(&pool, &cfg).await.unwrap();
    assert!(!run().await.unwrap());
    settle(&pool, &cfg).await;
    assert!(run().await.unwrap());
    assert_eq!(
        get(&h, query).await["results"][0]["topics"][1]["last_turn"],
        5
    );
    let successor = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO pty_sessions (id,repo,working_dir,state) VALUES ($1,'alpha','/tmp','live')",
    )
    .bind(successor)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE claude_sessions SET pty_session_id=$1 WHERE session_uuid=$2")
        .bind(successor)
        .bind(session)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(get(&h, query).await["results"], json!([]));
    append(&mut file, "What about previous incidents?");
    Ingester::new().tick(&pool, &cfg).await.unwrap();
    sqlx::query(
        "UPDATE pty_sessions SET state='orphaned', ended_at=now()-interval '2 minutes' WHERE id=$1",
    )
    .bind(successor)
    .execute(&pool)
    .await
    .unwrap();
    settle(&pool, &cfg).await;
    assert!(!run().await.unwrap());
    sqlx::query("UPDATE pty_sessions SET state='deleted' WHERE id=$1")
        .bind(successor)
        .execute(&pool)
        .await
        .unwrap();
    settle(&pool, &cfg).await;
    assert!(run().await.unwrap());
    assert_eq!(
        get(&h, query).await["results"][0]["topics"][1]["last_turn"],
        6
    );
}

#[tokio::test]
async fn cli_pages_multiple_conversations_from_the_same_closed_terminal() {
    let pool = fresh_pool().await;
    let home = classifier();
    let root = tempfile::tempdir().unwrap();
    let cfg = IngesterConfig::new(root.path().to_owned());
    let pty = Uuid::new_v4();
    let ids = [Uuid::new_v4(), Uuid::new_v4()];
    sqlx::query(
        "INSERT INTO pty_sessions (id,repo,working_dir,state,ended_at,current_session_uuid)
        VALUES ($1,'alpha','/tmp','deleted',now()-interval '5 minutes',$2)",
    )
    .bind(pty)
    .bind(ids[1])
    .execute(&pool)
    .await
    .unwrap();
    for id in ids {
        sqlx::query(
            "INSERT INTO claude_sessions (session_uuid,pty_session_id,agent)
            VALUES ($1,$2,'claude-code')",
        )
        .bind(id)
        .bind(pty)
        .execute(&pool)
        .await
        .unwrap();
        let mut file = fs::File::create(root.path().join(format!("{id}.jsonl"))).unwrap();
        for prompt in [
            "Check unauthorized access",
            "Why?",
            "Discuss embeddings",
            "Check CI logs",
        ] {
            append(&mut file, prompt);
        }
    }
    Ingester::new().tick(&pool, &cfg).await.unwrap();
    settle(&pool, &cfg).await;
    let h = Harness::new(pool.clone()).await;
    let query = "/v1/search?scope=all&include=topics&q=security+breaches&search_mode=lexical";
    assert!(get(&h, query).await["warnings"][0]
        .as_str()
        .unwrap()
        .contains("2 closed sessions"));
    for _ in ids {
        assert!(session_topics::run_once(&pool, home.path().to_owned())
            .await
            .unwrap());
    }
    let mut found = vec![];
    for offset in ["0", "1"] {
        let output = tokio::process::Command::new(env!("CARGO_BIN_EXE_sulion"))
            .env_clear()
            .env("SULION_RETRIEVAL_URL", &h.base)
            .env("SULION_RETRIEVAL_TOKEN", "test-token")
            .args([
                "retrieve",
                "sessions",
                "security breaches",
                "--scope",
                "all",
                "--limit",
                "1",
                "--offset",
                offset,
                "--mode",
                "lexical",
                "--json",
            ])
            .output()
            .await
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let body: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(body["warnings"], json!([]));
        assert_eq!(body["results"].as_array().unwrap().len(), 1);
        assert_eq!(body["next_offset"].as_i64(), (offset == "0").then_some(1));
        found.push(
            body["results"][0]["agent_session_uuid"]
                .as_str()
                .unwrap()
                .to_owned(),
        );
    }
    assert_ne!(found[0], found[1]);
    for id in ids {
        assert!(found.contains(&id.to_string()));
    }
}
