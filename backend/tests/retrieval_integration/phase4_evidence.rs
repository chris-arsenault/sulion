use super::*;
use sulion::ingest::{Ingester, IngesterConfig};

#[tokio::test]
async fn antigravity_edit_file_records_confirmed_edit_and_cross_repo_and_failed_edits_classify_truthfully(
) {
    let Some(_) = test_db_url() else {
        eprintln!("skipping: SULION_TEST_DB not set");
        return;
    };
    let pool = fresh_pool().await;
    let pty_id = Uuid::new_v4();
    let session = Uuid::new_v4();

    sqlx::query(
        "INSERT INTO repos (name, path) VALUES ('sulion', '/home/sulion/repos/sulion') \
         ON CONFLICT (name) DO UPDATE SET path = EXCLUDED.path",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO session_owners(id, tenant_id) VALUES ($1, 'personal')")
        .bind(pty_id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO pty_sessions \
            (id, repo, working_dir, state, created_at, current_session_uuid, current_session_agent) \
         VALUES ($1, 'sulion', '/home/sulion/repos/sulion', 'dead', NOW(), $2, 'antigravity')",
    )
    .bind(pty_id)
    .bind(session)
    .execute(&pool)
    .await
    .unwrap();

    let brain = tempfile::tempdir().unwrap();
    let logs = brain
        .path()
        .join(session.to_string())
        .join(".system_generated/logs");
    std::fs::create_dir_all(&logs).unwrap();
    let rows = [
        json!({"step_index": 0, "source": "SYSTEM", "type": "CONVERSATION_HISTORY"}),
        json!({
            "step_index": 1, "source": "USER_EXPLICIT", "type": "USER_INPUT", "status": "DONE",
            "created_at": "2026-12-03T12:00:00Z",
            "content": "<USER_REQUEST>\nFix file attribution across repos.\n</USER_REQUEST>"
        }),
        json!({
            "step_index": 2, "source": "MODEL", "type": "PLANNER_RESPONSE", "status": "DONE",
            "created_at": "2026-12-03T12:00:01Z",
            "content": "Applying edits and running git commands.",
            "tool_calls": [
                {
                    "name": "edit_file",
                    "args": {
                        "Path": "/home/sulion/repos/sulion/backend/src/ingest/canonical/antigravity.rs",
                        "Target": "old",
                        "Replacement": "new"
                    }
                },
                {
                    "name": "edit_file",
                    "args": {
                        "Path": "/home/sulion/repos/sulion/backend/src/ingest/canonical/tools.rs",
                        "Edits": [
                            {"Target": "a", "Replacement": "b"},
                            {"Target": "c", "Replacement": "d"}
                        ]
                    }
                },
                {
                    "name": "edit_file",
                    "args": {
                        "Path": "/home/sulion/repos/sulion/backend/src/failed_edit.rs",
                        "Target": "missing",
                        "Replacement": "never"
                    }
                },
                {
                    "name": "run_command",
                    "args": {
                        "CommandLine": "cd ../ahara-nas && git add hosts/nas/network.nix && git commit -m 'nas net'"
                    }
                },
                {
                    "name": "run_command",
                    "args": {
                        "CommandLine": "cd backend && git add src/lib.rs && git commit -m 'fix attribution'"
                    }
                }
            ]
        }),
        json!({"step_index": 3, "source": "MODEL", "type": "GENERIC", "status": "DONE",
            "created_at": "2026-12-03T12:00:02Z", "content": "Edited antigravity.rs"}),
        json!({"step_index": 4, "source": "MODEL", "type": "GENERIC", "status": "DONE",
            "created_at": "2026-12-03T12:00:03Z", "content": "Edited tools.rs"}),
        json!({"step_index": 5, "source": "MODEL", "type": "GENERIC", "status": "ERROR",
            "created_at": "2026-12-03T12:00:04Z", "content": "Target not found"}),
        json!({"step_index": 6, "source": "MODEL", "type": "GENERIC", "status": "DONE",
            "created_at": "2026-12-03T12:00:05Z", "content": "[main 9f8e7d6] nas net\n 1 file changed"}),
        json!({"step_index": 7, "source": "MODEL", "type": "GENERIC", "status": "DONE",
            "created_at": "2026-12-03T12:00:06Z", "content": "[main 1a2b3c4] fix attribution\n 1 file changed"}),
    ];
    let payload: String = rows.iter().map(|r| format!("{r}\n")).collect();
    std::fs::write(logs.join("transcript.jsonl"), &payload).unwrap();

    let config = IngesterConfig::new(brain.path().join("unused-claude"))
        .with_antigravity_brain_dir(brain.path().to_path_buf());
    Ingester::new().tick(&pool, &config).await.unwrap();

    let h = Harness::new(pool).await;
    let file_history = |path: &str| {
        let req = h.auth(
            h.client
                .get(format!("{}/v1/files/history", h.base))
                .query(&[("repo", "sulion"), ("path", path), ("limit", "10")]),
        );
        async move {
            req.send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json::<serde_json::Value>()
                .await
                .unwrap()
        }
    };

    let agy = file_history("backend/src/ingest/canonical/antigravity.rs").await;
    assert_eq!(agy.as_array().unwrap().len(), 1, "{agy:#}");
    assert_eq!(agy[0]["change_kind"], "confirmed_edit");
    assert_eq!(agy[0]["is_write"], true);

    let tools = file_history("backend/src/ingest/canonical/tools.rs").await;
    assert_eq!(tools.as_array().unwrap().len(), 1, "{tools:#}");
    assert_eq!(tools[0]["change_kind"], "confirmed_edit");
    assert_eq!(tools[0]["is_write"], true);

    let failed = file_history("backend/src/failed_edit.rs").await;
    assert_eq!(failed.as_array().unwrap().len(), 1, "{failed:#}");
    assert_eq!(failed[0]["change_kind"], "attempted_edit");
    assert_eq!(failed[0]["is_write"], false);

    let cross_repo = file_history("hosts/nas/network.nix").await;
    assert_eq!(
        cross_repo.as_array().unwrap().len(),
        0,
        "cross-repo path leaked into sulion: {cross_repo:#}"
    );

    let committed = file_history("backend/src/lib.rs").await;
    assert_eq!(committed.as_array().unwrap().len(), 1, "{committed:#}");
    assert_eq!(committed[0]["change_kind"], "committed_ref");
    assert_eq!(committed[0]["commit_sha"], "1a2b3c4");
    assert_eq!(committed[0]["is_write"], false);
}

#[tokio::test]
async fn query_aware_load_evidence_ranks_warm_latency_and_surfaces_silent_nonzero_exit_code() {
    let Some(_) = test_db_url() else {
        eprintln!("skipping: SULION_TEST_DB not set");
        return;
    };
    let pool = fresh_pool().await;
    let pty_id = Uuid::new_v4();
    let session_uuid = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query("INSERT INTO session_owners(id, tenant_id) VALUES ($1, 'personal')")
        .bind(pty_id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO pty_sessions (id, repo, working_dir, state) VALUES ($1, 'sulion', '/home/sulion/repos/sulion', 'dead')")
        .bind(pty_id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO claude_sessions (session_uuid, pty_session_id, agent, started_at) VALUES ($1, $2, 'claude-code', $3)")
        .bind(session_uuid)
        .bind(pty_id)
        .bind(now)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO agent_session_metadata (session_uuid, agent, model, cwd) VALUES ($1, 'claude-code', 'claude-opus', '/home/sulion/repos/sulion')")
        .bind(session_uuid)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO events (session_uuid, byte_offset, timestamp, kind, payload, agent, speaker, content_kind, search_text) \
         VALUES ($1, 5326762, $2, 'assistant', '{}', 'claude-code', 'assistant', 'text', 'firewall warm latency bench')",
    )
    .bind(session_uuid)
    .bind(now)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO event_blocks (session_uuid, byte_offset, ord, kind, text) \
         VALUES ($1, 5326762, 0, 'text', 'Verified firewall warm latency after pushing the update.')",
    )
    .bind(session_uuid)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO timeline_turns \
            (session_uuid, turn_id, turn_ord, preview, user_prompt_text, start_timestamp, end_timestamp, \
             duration_ms, event_count, operation_count, thinking_count, has_errors, markdown) \
         VALUES ($1, 5326762, 0, 'firewall warm latency check', 'measure firewall warm latency', $2, $2, \
                 0, 1, 8, 0, false, 'Verified firewall warm latency.')",
    )
    .bind(session_uuid)
    .bind(now)
    .execute(&pool)
    .await
    .unwrap();

    let ops = [
        (
            0,
            "read",
            "read",
            "inspect",
            json!({"path": "firewall.nix"}),
            "config",
        ),
        (
            1,
            "bash",
            "bash",
            "utility",
            json!({"command": "ls -la && rg latency src"}),
            "noise",
        ),
        (
            2,
            "bash",
            "bash",
            "utility",
            json!({"command": "git push origin main"}),
            "Everything up-to-date",
        ),
        (
            3,
            "bash",
            "bash",
            "utility",
            json!({"command": "curl -s https://fw/health"}),
            "cold call: 980ms",
        ),
        (
            4,
            "bash",
            "bash",
            "utility",
            json!({"command": "kubectl rollout status deploy/fw"}),
            "waiting...\nCommand exited with code 1",
        ),
        (
            5,
            "bash",
            "bash",
            "utility",
            json!({"command": "for i in 1 2 3 4 5; do curl -s https://fw/health; done"}),
            "warm latency samples (ms): 191, 202, 209, 234, 197",
        ),
        (
            6,
            "bash",
            "bash",
            "utility",
            json!({"command": "make deploy"}),
            "deployed",
        ),
        (
            7,
            "bash",
            "bash",
            "utility",
            json!({"command": "aws ecs describe-services --cluster prod"}),
            "ACTIVE",
        ),
    ];
    for (ord, name, op_type, cat, input, result) in ops {
        sqlx::query(
            "INSERT INTO timeline_operations \
                (session_uuid, turn_id, operation_ord, pair_id, name, operation_type, operation_category, \
                 input, result_content, result_is_error, is_error, is_pending) \
             VALUES ($1, 5326762, $2, $3, $4, $5, $6, $7, $8, false, false, false)",
        )
        .bind(session_uuid)
        .bind(ord)
        .bind(format!("op-{ord}"))
        .bind(name)
        .bind(op_type)
        .bind(cat)
        .bind(input)
        .bind(result)
        .execute(&pool)
        .await
        .unwrap();
    }

    let h = Harness::new(pool).await;
    let body: serde_json::Value = h
        .auth(
            h.client
                .get(format!("{}/v1/search", h.base))
                .query(&[
                    ("q", "firewall warm latency"),
                    ("search_mode", "lexical"),
                    ("include", "assistant"),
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

    let results = body["results"].as_array().unwrap();
    assert_eq!(results.len(), 1, "{body:#}");
    let evidence = &results[0]["evidence"];
    assert_eq!(evidence["total_operations"], 8, "{evidence:#}");
    let ev_ops = evidence["operations"].as_array().unwrap();
    assert_eq!(ev_ops.len(), 4, "{evidence:#}");
    assert_eq!(ev_ops[0]["operation_ord"], 5, "{ev_ops:#?}");
    let excerpt = ev_ops[0]["excerpt"].as_str().unwrap();
    assert!(
        excerpt.contains("202") && excerpt.contains("191"),
        "{excerpt}"
    );

    let silent_err = ev_ops
        .iter()
        .find(|op| op["operation_ord"] == 4)
        .expect("silent nonzero exit op surfaced in top 4");
    assert_eq!(silent_err["exit_code"], 1, "{silent_err:#}");
    assert_eq!(silent_err["is_error"], true, "{silent_err:#}");

    assert!(
        !ev_ops
            .iter()
            .any(|op| op["operation_ord"] == 0 || op["operation_ord"] == 1),
        "low-value read/ls ops leaked into default evidence: {ev_ops:#?}"
    );
}

#[tokio::test]
async fn tools_search_finds_nontrivial_shell_commands_without_low_value_opt_in() {
    let Some(_) = test_db_url() else {
        eprintln!("skipping: SULION_TEST_DB not set");
        return;
    };
    let pool = fresh_pool().await;
    let session_uuid = seed_retrieval_fixture(&pool).await;

    let extra_ops = [
        (
            1,
            "bash",
            json!({"command": "ls -la && rg state_move_token src && cat README.md"}),
            "state_move_token in noise",
        ),
        (
            2,
            "bash",
            json!({"command": "terraform state mv module.old_state_move_token module.new"}),
            "Moved successfully",
        ),
        (
            3,
            "bash",
            json!({"command": "npx vitest run tests/state_move_token.test.ts"}),
            "1 passed",
        ),
    ];
    for (ord, name, input, result) in extra_ops {
        sqlx::query(
            "INSERT INTO timeline_operations \
                (session_uuid, turn_id, operation_ord, pair_id, name, operation_type, operation_category, \
                 input, result_content, result_is_error, is_error, is_pending) \
             VALUES ($1, 10, $2, $3, $4, 'bash', 'utility', $5, $6, false, false, false)",
        )
        .bind(session_uuid)
        .bind(ord)
        .bind(format!("op-shell-{ord}"))
        .bind(name)
        .bind(input)
        .bind(result)
        .execute(&pool)
        .await
        .unwrap();
    }

    let h = Harness::new(pool).await;
    let default_tools: serde_json::Value = h
        .auth(
            h.client
                .get(format!("{}/v1/search", h.base))
                .query(&[
                    ("q", "state_move_token"),
                    ("search_mode", "lexical"),
                    ("include", "tools"),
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

    let ords: Vec<i64> = default_tools["results"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["operation_ord"].as_i64())
        .collect();
    assert!(ords.contains(&2), "terraform op missing: {default_tools:#}");
    assert!(ords.contains(&3), "vitest op missing: {default_tools:#}");
    assert!(
        !ords.contains(&1),
        "ls/rg/cat noise leaked: {default_tools:#}"
    );

    let with_low_value: serde_json::Value = h
        .auth(
            h.client
                .get(format!("{}/v1/search", h.base))
                .query(&[
                    ("q", "state_move_token"),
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
    let all_ords: Vec<i64> = with_low_value["results"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["operation_ord"].as_i64())
        .collect();
    assert!(
        all_ords.contains(&1),
        "low-value opt-in should include ls/rg/cat: {with_low_value:#}"
    );
}
