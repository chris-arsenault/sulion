use serde_json::json;
use sulion::brain::{self, Authority, KnowledgeKind, KnowledgeState, RevisionInput};
use sulion::maintenance::ecosystem::{propose_rollout, ProposeRolloutInput};
use sulion::notifications::{self, CreateNotification, NotificationSeverity};
use uuid::Uuid;

use super::Harness;

#[tokio::test]
async fn notifications_and_maintenance_eligibility_lifecycle() {
    let h = Harness::new().await;

    // Seed three repos in repo_runtime_state:
    // 1. active chris-arsenault repo (eligible)
    // 2. employer excellaco repo (excluded)
    // 3. dormant chris-arsenault repo (excluded)
    for (name, origin, days_ago) in [
        ("sulion", "git@github.com:chris-arsenault/sulion.git", 2_i64),
        ("oig-cdo", "git@github.com:excellaco/oig-cdo.git", 1_i64),
        (
            "old-demo",
            "git@github.com:chris-arsenault/old-demo.git",
            180_i64,
        ),
    ] {
        let dir = h.repos_root().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        sqlx::query(
            "INSERT INTO repo_runtime_state (
                 repo_name, path, exists, origin_url, head_committed_at,
                 next_status_at, next_ci_at, next_dora_at, next_git_activity_at
             )
             VALUES (
                 $1, $2, TRUE, $3, NOW() - make_interval(days => $4),
                 NOW() + INTERVAL '1 hour', NOW() + INTERVAL '1 hour',
                 NOW() + INTERVAL '1 hour', NOW() + INTERVAL '1 hour'
             )
             ON CONFLICT (repo_name) DO UPDATE
                SET path = EXCLUDED.path,
                    exists = TRUE,
                    origin_url = EXCLUDED.origin_url,
                    head_committed_at = EXCLUDED.head_committed_at,
                    next_status_at = EXCLUDED.next_status_at,
                    next_ci_at = EXCLUDED.next_ci_at,
                    next_dora_at = EXCLUDED.next_dora_at,
                    next_git_activity_at = EXCLUDED.next_git_activity_at",
        )
        .bind(name)
        .bind(dir.to_string_lossy().as_ref())
        .bind(origin)
        .bind(days_ago as i32)
        .execute(&h.state.pool)
        .await
        .unwrap();
    }

    // Create notification + verify deduplication updates the same row.
    let n1 = notifications::create_or_update(
        &h.state.pool,
        CreateNotification {
            kind: "package_update_blocked".to_owned(),
            severity: NotificationSeverity::ActionRequired,
            repo_name: Some("sulion".to_owned()),
            workspace_id: None,
            session_uuid: None,
            run_url: None,
            brain_memory_id: None,
            title: "Major bump blocked".to_owned(),
            summary: "react 19 -> 20 broke tests".to_owned(),
            details_json: json!({ "pkg": "react" }),
            dedupe_key: Some("maint:pkg:sulion".to_owned()),
        },
    )
    .await
    .unwrap();
    let n2 = notifications::create_or_update(
        &h.state.pool,
        CreateNotification {
            kind: "package_update_blocked".to_owned(),
            severity: NotificationSeverity::ActionRequired,
            repo_name: Some("sulion".to_owned()),
            workspace_id: None,
            session_uuid: None,
            run_url: None,
            brain_memory_id: None,
            title: "Major bump blocked (updated)".to_owned(),
            summary: "react 19 -> 20 still blocked".to_owned(),
            details_json: json!({ "pkg": "react", "attempt": 2 }),
            dedupe_key: Some("maint:pkg:sulion".to_owned()),
        },
    )
    .await
    .unwrap();
    assert_eq!(n1.id, n2.id);

    // App-state surfaces the open notification.
    let app_state: serde_json::Value = h
        .client
        .get(format!("{}/api/app-state", h.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let notifs = app_state["notifications"].as_array().unwrap();
    assert_eq!(notifs.len(), 1);
    assert_eq!(notifs[0]["title"], "Major bump blocked (updated)");

    // Resolve via REST API and confirm it leaves open app-state notifications.
    let resolved: serde_json::Value = h
        .client
        .post(format!("{}/api/notifications/{}/state", h.base, n1.id))
        .json(&json!({ "state": "resolved" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(resolved["state"], "resolved");

    let list_open: Vec<serde_json::Value> = h
        .client
        .get(format!("{}/api/notifications", h.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(list_open.is_empty());

    // Maintenance status reflects exact eligibility rules.
    let status: serde_json::Value = h
        .client
        .get(format!("{}/api/maintenance/status", h.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let repos = status["repos"].as_array().unwrap();
    let by_name = |name: &str| repos.iter().find(|r| r["repo_name"] == name).unwrap();
    assert_eq!(by_name("sulion")["eligible"], true);
    assert_eq!(by_name("oig-cdo")["eligible"], false);
    assert_eq!(by_name("old-demo")["eligible"], false);

    // Muting sulion flips eligibility to false via REST API.
    let muted_status: serde_json::Value = h
        .client
        .put(format!("{}/api/maintenance/repos/sulion/mute", h.base))
        .json(&json!({ "muted": true, "reason": "release freeze" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let sulion_muted = muted_status["repos"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["repo_name"] == "sulion")
        .unwrap();
    assert_eq!(sulion_muted["eligible"], false);
    assert_eq!(sulion_muted["muted"], true);

    // Propose an ecosystem rollout backed by a Brain memory and pause it via API.
    let memory = brain::save(
        &h.state.pool,
        Uuid::new_v4(),
        None,
        RevisionInput {
            kind: KnowledgeKind::Pattern,
            title: "Fast Rust dev profile and Clippy threshold 25".to_owned(),
            body: "Ported from vellum-and-vector commit 1176ac8a".to_owned(),
            authority: Authority::Observation,
            mandatory: false,
            confidence: Some(0.9),
            repository: None,
            collection_id: None,
            applicability: vec!["rust".to_owned(), "clippy".to_owned()],
            state: KnowledgeState::Active,
            valid_from: None,
            valid_until: None,
            change_reason: None,
            evidence: None,
            relations: None,
        },
        "test",
    )
    .await
    .unwrap();
    let rollout_id = propose_rollout(
        &h.state.pool,
        ProposeRolloutInput {
            brain_memory_id: memory.revision.memory_id,
            source_repo: "vellum-and-vector".to_owned(),
            source_commit: Some("1176ac8a".to_owned()),
            title: "Fast Rust dev profile & Clippy 25".to_owned(),
            summary: "Speed up Rust dev/test builds and relax cognitive complexity threshold"
                .to_owned(),
            instructions: "Add [profile.dev] and update clippy.toml threshold to 25".to_owned(),
            applicability_tags: vec!["rust".to_owned(), "clippy".to_owned()],
        },
    )
    .await
    .unwrap();
    // Deduplication returns the same rollout ID for the same Brain memory.
    let rollout_id_2 = propose_rollout(
        &h.state.pool,
        ProposeRolloutInput {
            brain_memory_id: memory.revision.memory_id,
            source_repo: "vellum-and-vector".to_owned(),
            source_commit: None,
            title: "Duplicate".to_owned(),
            summary: "Duplicate".to_owned(),
            instructions: "Duplicate".to_owned(),
            applicability_tags: vec!["rust".to_owned()],
        },
    )
    .await
    .unwrap();
    assert_eq!(rollout_id, rollout_id_2);

    let paused: serde_json::Value = h
        .client
        .post(format!(
            "{}/api/maintenance/rollouts/{}/status",
            h.base, rollout_id
        ))
        .json(&json!({ "status": "paused", "reason": "hold" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(paused["rollouts"][0]["status"], "paused");
    assert_eq!(paused["rollouts"][0]["pause_reason"], "hold");
}
