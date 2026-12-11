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
            embedding_dimensions: 768,
            embedding_batch_size: 8,
            embedding_max_chars: 6000,
            embedding_chunk_max: 10,
            semantic_min_score: 0.5,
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
