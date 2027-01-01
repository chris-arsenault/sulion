use super::*;
use sulion::brain::RevisionInput;

#[tokio::test]
async fn brain_semantic_search_indexes_revision_content_and_skips_obsolete_vectors() {
    let pool = fresh_pool().await;
    let h = Harness::new_with_config(
        pool.clone(),
        retrieval::RetrievalConfig {
            listen: "127.0.0.1:0".parse().unwrap(),
            db_url: String::new(),
            token: "test-token".into(),
            embedding_service_url: start_embedding_server().await,
            embedding_model: "test-embed".into(),
            embedding_dimensions: 1024,
            embedding_batch_size: 8,
            embedding_max_chars: 6000,
            embedding_chunk_max: 10,
            semantic_min_score: 0.25,
            background_index_seconds: None,
        },
    )
    .await;
    let matching = Uuid::new_v4();
    let distractor = Uuid::new_v4();
    let input = |body: &str| -> RevisionInput {
        serde_json::from_value(json!({
            "kind": "lesson", "title": "Engineering lesson", "body": body, "authority": "observation"
        }))
        .unwrap()
    };
    for (id, body) in [
        (matching, "Use semantic retrieval"),
        (distractor, "Run exec_command"),
    ] {
        sulion::brain::save(&pool, id, None, input(body), "fixture")
            .await
            .unwrap();
    }
    retrieval::run_brain_index_once_for_tests(&h.state)
        .await
        .unwrap();
    let url = format!("{}/v1/brain/search?q=semantic+retrieval", h.base);
    assert_eq!(
        h.client.get(&url).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    let results = || async {
        h.auth(h.client.get(&url))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Vec<serde_json::Value>>()
            .await
            .unwrap()
    };
    let hits = results().await;
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0]["memory_id"], matching.to_string());

    sulion::brain::save(
        &pool,
        matching,
        Some(1),
        input("Revised without a matching vector"),
        "fixture",
    )
    .await
    .unwrap();
    assert!(results().await.is_empty());
    retrieval::run_brain_index_once_for_tests(&h.state)
        .await
        .unwrap();
    assert!(results().await.is_empty());
    let vector_count: i64 = sqlx::query_scalar("SELECT count(*) FROM brain_embeddings")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(vector_count, 3);
}

#[tokio::test]
async fn brain_effective_recall_combines_mandatory_semantic_and_logs_delivery() {
    let pool = fresh_pool().await;
    let h = Harness::new_with_config(
        pool.clone(),
        retrieval::RetrievalConfig {
            listen: "127.0.0.1:0".parse().unwrap(),
            db_url: String::new(),
            token: "test-token".into(),
            embedding_service_url: start_embedding_server().await,
            embedding_model: "test-embed".into(),
            embedding_dimensions: 1024,
            embedding_batch_size: 8,
            embedding_max_chars: 6000,
            embedding_chunk_max: 10,
            semantic_min_score: 0.25,
            background_index_seconds: None,
        },
    )
    .await;

    sqlx::query(
        "INSERT INTO repo_runtime_state (repo_name, path) VALUES ('recall-repo', '/recall')
         ON CONFLICT (repo_name) DO UPDATE SET path = EXCLUDED.path, exists = TRUE",
    )
    .execute(&pool)
    .await
    .unwrap();

    let mandatory_id = Uuid::new_v4();
    let semantic_id = Uuid::new_v4();
    let distractor_id = Uuid::new_v4();

    let save = |id: Uuid, value: serde_json::Value| {
        let pool = pool.clone();
        async move {
            let input: RevisionInput = serde_json::from_value(value).unwrap();
            sulion::brain::save(&pool, id, None, input, "fixture")
                .await
                .unwrap();
        }
    };

    save(
        mandatory_id,
        json!({
            "kind": "guidance",
            "title": "Never push without authorization",
            "body": "Explicit approval is required before git push.",
            "authority": "user",
            "mandatory": true,
            "repository": "recall-repo"
        }),
    )
    .await;
    save(
        semantic_id,
        json!({
            "kind": "lesson",
            "title": "Vector search hint",
            "body": "Use semantic retrieval for cross-session questions",
            "authority": "observation",
            "repository": "recall-repo"
        }),
    )
    .await;
    save(
        distractor_id,
        json!({
            "kind": "lesson",
            "title": "Shell command note",
            "body": "Run exec_command",
            "authority": "observation",
            "repository": "recall-repo"
        }),
    )
    .await;

    retrieval::run_brain_index_once_for_tests(&h.state)
        .await
        .unwrap();

    let resp: serde_json::Value = h
        .auth(
            h.client
                .post(format!("{}/v1/brain/effective", h.base))
                .header("x-sulion-repo", "recall-repo")
                .json(&json!({"q": "semantic retrieval", "log_recall": true})),
        )
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();

    assert_eq!(resp["mandatory"].as_array().unwrap().len(), 1);
    assert_eq!(resp["mandatory"][0]["memory_id"], mandatory_id.to_string());
    assert_eq!(resp["relevant"].as_array().unwrap().len(), 1);
    assert_eq!(resp["relevant"][0]["memory_id"], semantic_id.to_string());
    assert!(resp["relevant"][0]["score"].as_f64().unwrap() >= 0.5);

    let recall_event_id: Uuid = serde_json::from_value(resp["recall_event_id"].clone()).unwrap();
    let logged_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM brain_recall_event_revisions WHERE recall_event_id = $1",
    )
    .bind(recall_event_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(logged_count, 2);
}
