use super::*;
use jsonwebtoken::{encode, Algorithm, EncodingKey, Header};
use serde_json::Value;

#[tokio::test]
async fn plan_connector_authenticates_and_shares_plans_across_repositories() {
    let h = Harness::new().await;
    let issuer_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let issuer = format!("http://{}", issuer_listener.local_addr().unwrap());
    let jwks =
        serde_json::from_str::<Value>(include_str!("../fixtures/auth-test-jwks.json")).unwrap();
    let authority = axum::Router::new()
        .route(
            "/.well-known/jwks.json",
            axum::routing::get(move || async move { axum::Json(jwks) }),
        )
        .route(
            "/v1/auth/check",
            axum::routing::post(|| async { reqwest::StatusCode::NO_CONTENT }),
        );
    let issuer_task =
        tokio::spawn(async { axum::serve(issuer_listener, authority).await.unwrap() });
    let broker_url = std::env::var_os("SULION_SECRET_BROKER_URL");
    let broker_token = std::env::var_os("SULION_SECRET_BROKER_REGISTRATION_TOKEN");
    std::env::set_var("SULION_SECRET_BROKER_URL", &issuer);
    std::env::set_var("SULION_SECRET_BROKER_REGISTRATION_TOKEN", "fixture");

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let auth = sulion::auth::AuthState::new(sulion::config::AuthConfig {
        issuer_url: issuer.clone(),
        client_id: "fixture-browser".into(),
    });
    let app = sulion::api::test_plan_mcp_router(h.state.clone(), Arc::new(auth));
    let server = tokio::spawn(async { axum::serve(listener, app).await.unwrap() });
    let url = format!("{base}/mcp");
    let metadata: Value = h
        .client
        .get(format!("{base}/.well-known/oauth-protected-resource"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(metadata["resource"], "https://sulion.test/mcp");
    // Agents discover the shared pool from here and sign in by client ID metadata document.
    assert_eq!(metadata["authorization_servers"], json!([issuer]));
    let metadata_mcp: Value = h
        .client
        .get(format!("{base}/.well-known/oauth-protected-resource/mcp"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(metadata_mcp, metadata);
    assert_eq!(
        h.client
            .get(format!("{base}/.well-known/oauth-authorization-server"))
            .send()
            .await
            .unwrap()
            .status(),
        reqwest::StatusCode::NOT_FOUND
    );
    let mut header = Header::new(Algorithm::RS256);
    header.kid = Some("fixture".into());
    let key =
        EncodingKey::from_rsa_pem(include_bytes!("../fixtures/auth-test-private.pem")).unwrap();
    let sign = |subject, username, client, audience: Option<&str>| {
        let now = chrono::Utc::now().timestamp();
        let mut claims = json!({"sub": subject, "username": username, "client_id": client, "token_use": "access", "ahara_apps": ["sulion"], "iss": issuer, "iat": now, "auth_time": now, "exp": now + 300});
        if let Some(audience) = audience {
            claims["aud"] = json!(audience);
        }
        encode(&header, &claims, &key).unwrap()
    };
    // A chat agent's client ID is its metadata document URL.
    let agent = "https://claude.ai/oauth/mcp-oauth-client-metadata";
    let token = sign(
        "fixture-user",
        "fixture-owner",
        agent,
        Some("https://sulion.test/mcp"),
    );
    let unbound = sign("fixture-user", "fixture-owner", agent, None);
    let request = || {
        h.client
            .post(&url)
            .header("Host", "sulion.test")
            .header("Accept", "application/json, text/event-stream")
    };
    let challenge = request().send().await.unwrap();
    assert_eq!(challenge.status(), reqwest::StatusCode::UNAUTHORIZED);
    assert_eq!(
        challenge.headers()["www-authenticate"],
        "Bearer resource_metadata=\"https://sulion.test/.well-known/oauth-protected-resource\""
    );
    // The browser's token, which carries no audience, does not open the connector.
    let browser = sign("fixture-user", "fixture-owner", "fixture-browser", None);
    for refused in [browser, unbound] {
        assert_eq!(
            request()
                .bearer_auth(refused)
                .send()
                .await
                .unwrap()
                .status(),
            reqwest::StatusCode::UNAUTHORIZED
        );
    }
    let wrong_audience = sign(
        "fixture-user",
        "fixture-owner",
        agent,
        Some("https://other.test/mcp"),
    );
    assert_eq!(
        request()
            .bearer_auth(wrong_audience)
            .send()
            .await
            .unwrap()
            .status(),
        reqwest::StatusCode::UNAUTHORIZED
    );
    let other_user = sign(
        "other-user",
        "other-account",
        agent,
        Some("https://sulion.test/mcp"),
    );
    assert_eq!(
        request()
            .bearer_auth(other_user)
            .send()
            .await
            .unwrap()
            .status(),
        reqwest::StatusCode::FORBIDDEN
    );
    let initialize: Value = request().bearer_auth(&token).json(&json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "fixture", "version": "1"}}})).send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    assert!(
        initialize["result"]["capabilities"]["tools"].is_object(),
        "{initialize}"
    );
    let instructions = initialize["result"]["instructions"].as_str().unwrap();
    assert!(instructions.contains("list_plan_roots"));
    assert!(instructions.contains("get_plan_tree"));
    let rpc = |body: Value| {
        let request = request()
            .bearer_auth(&token)
            .header("MCP-Protocol-Version", "2025-11-25")
            .json(&body);
        async move {
            request
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json::<Value>()
                .await
                .unwrap()
        }
    };
    let listed = rpc(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"})).await;
    let tools = listed["result"]["tools"].as_array().unwrap();
    for expected_tool in [
        "list_repositories",
        "list_plan_roots",
        "get_plan_tree",
        "read_plan_node",
        "list_ready_nodes",
        "list_open_questions",
        "create_plan_node",
        "edit_plan_node",
        "move_plan_node",
        "add_plan_dependency",
        "remove_plan_dependency",
        "add_plan_entry",
        "edit_plan_entry",
        "retire_plan_entry",
        "set_plan_basis",
        "record_plan_evidence",
        "patch_plan",
        "plan_history",
        "list_repo_arconis_diagrams",
        "register_arconis_diagram",
        "attach_arconis_diagram",
        "detach_arconis_diagram",
    ] {
        assert!(
            tools.iter().any(|tool| tool["name"] == expected_tool),
            "missing canonical MCP tool {expected_tool}"
        );
    }
    assert!(!tools.iter().any(|tool| tool["name"] == "save_plan"));
    assert!(!tools.iter().any(|tool| tool["name"] == "create_plan"));
    let schema =
        |name: &str| &tools.iter().find(|tool| tool["name"] == name).unwrap()["inputSchema"];
    assert!(!schema("edit_plan_node")["required"]
        .as_array()
        .unwrap()
        .contains(&json!("revision")));
    let required = schema("patch_plan")["required"].as_array().unwrap();
    assert!(required.contains(&json!("repo")) && required.contains(&json!("operations")));

    let call = |name: &str, arguments: Value| {
        rpc(json!({
            "jsonrpc": "2.0",
            "id": 20,
            "method": "tools/call",
            "params": { "name": name, "arguments": arguments }
        }))
    };

    let denied = call("list_plan_roots", json!({"repo": "../alpha"})).await;
    assert_eq!(denied["result"]["isError"], true);

    sqlx::query(
        "INSERT INTO repo_runtime_state (repo_name, path) VALUES ('alpha', '/repos/alpha')",
    )
    .execute(&h.state.pool)
    .await
    .unwrap();
    let second_repo_node: Value = h
        .client
        .post(format!("{}/api/repos/second-repo/plan-nodes", h.base))
        .json(&json!({"title": "Second project", "body": "Build"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let second_repo_id = second_repo_node["id"].as_str().unwrap();

    let repositories = call("list_repositories", json!({})).await;
    assert_eq!(
        repositories["result"]["structuredContent"]["repositories"],
        json!(["alpha", "second-repo"])
    );

    let roots = call("list_plan_roots", json!({"repo": "second-repo"})).await;
    assert_eq!(
        roots["result"]["structuredContent"]["roots"][0]["id"],
        second_repo_id
    );

    let read = call(
        "read_plan_node",
        json!({"repo": "second-repo", "node": "Second project"}),
    )
    .await;
    assert_eq!(
        read["result"]["structuredContent"]["node"]["id"],
        second_repo_id
    );
    assert!(read["result"]["structuredContent"]["node"]
        .get("attachments")
        .is_none());

    let edited = call(
        "edit_plan_node",
        json!({"node_id": second_repo_id, "body": "Edited from MCP"}),
    )
    .await;
    assert_eq!(
        edited["result"]["structuredContent"]["node"]["body"],
        "Edited from MCP"
    );

    // Create root + child in `alpha` via MCP.
    let created_root = call(
        "create_plan_node",
        json!({"repo": "alpha", "title": "City design", "body": "Initial draft"}),
    )
    .await;
    let root = &created_root["result"]["structuredContent"]["node"];
    let root_id = root["id"]
        .as_str()
        .unwrap_or_else(|| panic!("{created_root}"));
    assert_eq!(root["url"], format!("https://sulion.test/?node={root_id}"));

    let created_child = call(
        "create_plan_node",
        json!({
            "repo": "alpha",
            "parent_id": root_id,
            "title": "Build streets",
            "state": "ready",
            "size": "m",
            "acceptance": "Streets connect cleanly"
        }),
    )
    .await;
    let child = &created_child["result"]["structuredContent"]["node"];
    let child_id = child["id"]
        .as_str()
        .unwrap_or_else(|| panic!("{created_child}"));

    // Add boundary, blocking question, and decision entries via MCP.
    let added_boundary = call(
        "add_plan_entry",
        json!({
            "node_id": root_id,
            "kind": "boundary",
            "attribution": "user_requirement",
            "text": "Keep existing refinement loop"
        }),
    )
    .await;
    assert_eq!(
        added_boundary["result"]["isError"], false,
        "{added_boundary}"
    );
    let boundary_id = added_boundary["result"]["structuredContent"]["entry"]["id"]
        .as_str()
        .unwrap();

    let added_question = call(
        "add_plan_entry",
        json!({
            "node_id": root_id,
            "kind": "question",
            "text": "Which grid spacing?",
            "blocking": true
        }),
    )
    .await;
    assert_eq!(
        added_question["result"]["isError"], false,
        "{added_question}"
    );
    let question_id = added_question["result"]["structuredContent"]["entry"]["id"]
        .as_str()
        .unwrap();

    let open_qs = call("list_open_questions", json!({"repo": "alpha"})).await;
    assert_eq!(
        open_qs["result"]["structuredContent"]["questions"][0]["entry"]["id"],
        question_id
    );
    let ready_blocked = call("list_ready_nodes", json!({"repo": "alpha"})).await;
    assert_eq!(
        ready_blocked["result"]["structuredContent"]["nodes"],
        json!([])
    );

    let added_decision = call(
        "add_plan_entry",
        json!({
            "node_id": root_id,
            "kind": "decision",
            "text": "Use 32m blocks"
        }),
    )
    .await;
    let decision_id = added_decision["result"]["structuredContent"]["entry"]["id"]
        .as_str()
        .unwrap();

    let answered = call(
        "edit_plan_entry",
        json!({"entry_id": question_id, "answer_entry_id": decision_id}),
    )
    .await;
    assert_eq!(answered["result"]["isError"], false, "{answered}");

    let ready_now = call("list_ready_nodes", json!({"repo": "alpha"})).await;
    assert_eq!(
        ready_now["result"]["structuredContent"]["nodes"][0]["id"],
        child_id
    );

    // Basis + evidence + move + dependency via MCP.
    let basis_res = call(
        "set_plan_basis",
        json!({"node_id": child_id, "entry_ids": [boundary_id]}),
    )
    .await;
    assert_eq!(basis_res["result"]["isError"], false, "{basis_res}");

    let ev_res = call(
        "record_plan_evidence",
        json!({
            "node_id": child_id,
            "observation": "Verified street spacing fixture",
            "reference": "src/grid.rs"
        }),
    )
    .await;
    assert_eq!(ev_res["result"]["isError"], false, "{ev_res}");

    // Patch plan atomically with temp_id / parent_ref + stale revision rejection.
    let root_before_patch = call("read_plan_node", json!({"node": root_id})).await;
    let root_rev = root_before_patch["result"]["structuredContent"]["node"]["revision"]
        .as_i64()
        .unwrap();
    let patch_args = json!({
        "repo": "alpha",
        "reason": "Refine city fabric",
        "operations": [
            {
                "op": "edit_node",
                "node_id": root_id,
                "body": "Refine city fabric",
                "revision": root_rev
            },
            {
                "op": "create_node",
                "temp_id": "drainage",
                "parent_id": root_id,
                "title": "City drainage",
                "state": "ready"
            },
            {
                "op": "create_node",
                "parent_ref": "drainage",
                "title": "Drain streets",
                "state": "ready"
            }
        ]
    });
    let batched = call("patch_plan", patch_args.clone()).await;
    assert_eq!(batched["result"]["isError"], false, "{batched}");
    let drainage_id = batched["result"]["structuredContent"]["created_node_ids"]["drainage"]
        .as_str()
        .unwrap();

    // Re-running with stale revision fails.
    let stale = call("patch_plan", patch_args).await;
    assert_eq!(stale["result"]["isError"], true);

    // Move drainage before child + add & remove dependency.
    let moved = call(
        "move_plan_node",
        json!({"node_id": drainage_id, "to_start": true}),
    )
    .await;
    assert_eq!(moved["result"]["isError"], false, "{moved}");
    assert_eq!(moved["result"]["structuredContent"]["node"]["position"], 1);

    let dep_added = call(
        "add_plan_dependency",
        json!({"node_id": child_id, "depends_on_id": drainage_id}),
    )
    .await;
    assert_eq!(dep_added["result"]["isError"], false, "{dep_added}");
    let dep_removed = call(
        "remove_plan_dependency",
        json!({"node_id": child_id, "depends_on_id": drainage_id}),
    )
    .await;
    assert_eq!(dep_removed["result"]["isError"], false, "{dep_removed}");

    // Retire decision -> question reopens.
    let retired = call("retire_plan_entry", json!({"entry_id": decision_id})).await;
    assert_eq!(retired["result"]["isError"], false, "{retired}");
    let reopened = call("list_open_questions", json!({"repo": "alpha"})).await;
    assert_eq!(
        reopened["result"]["structuredContent"]["questions"][0]["entry"]["id"],
        question_id
    );

    // Tree and history via MCP.
    let tree = call(
        "get_plan_tree",
        json!({"repo": "alpha", "root_id": root_id}),
    )
    .await;
    assert_eq!(
        tree["result"]["structuredContent"]["nodes"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
    let history = call(
        "plan_history",
        json!({"node_id": root_id, "after_revision": 1}),
    )
    .await;
    assert!(!history["result"]["structuredContent"]["events"]
        .as_array()
        .unwrap()
        .is_empty());

    // REST reads the same state.
    let rest_root: Value = h
        .client
        .get(format!("{}/api/plan-nodes/{root_id}", h.base))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(rest_root["body"], "Refine city fabric");
    assert_eq!(rest_root["attachments"], json!([]));

    // Terminal handoff via `sulion plan` CLI.
    let mcp_url = std::env::var_os("SULION_PLAN_MCP_URL");
    std::env::set_var("SULION_PLAN_MCP_URL", "https://sulion.test/mcp");
    let terminal_diagram = verify_terminal_handoff(&h, root_id, boundary_id, child_id).await;
    restore_env("SULION_PLAN_MCP_URL", mcp_url);

    // Arconis diagram register / attach / detach via MCP.
    let workspace_id = Uuid::new_v4();
    let room_id = "a".repeat(48);
    let registered = call(
        "register_arconis_diagram",
        json!({
            "repo": "alpha",
            "workspace_id": workspace_id,
            "room_id": room_id,
            "title": "City fabric"
        }),
    )
    .await;
    let diagram = &registered["result"]["structuredContent"]["diagram"];
    assert_eq!(diagram["workspace_id"], json!(workspace_id), "{registered}");
    assert_eq!(
        diagram["url"],
        format!("https://arconis.ahara.io/#room={room_id}")
    );

    // Attaching a diagram registered in `alpha` to a node in `second-repo` fails.
    let other_repo = call(
        "attach_arconis_diagram",
        json!({
            "node_id": second_repo_id,
            "workspace_id": workspace_id,
            "object_id": "streets"
        }),
    )
    .await;
    assert_eq!(other_repo["result"]["isError"], true);

    let linked = call(
        "attach_arconis_diagram",
        json!({
            "node_id": child_id,
            "workspace_id": workspace_id,
            "object_id": "streets"
        }),
    )
    .await;
    let linked_node = &linked["result"]["structuredContent"]["node"];
    assert_eq!(
        linked_node["diagrams"][0]["object_id"], "streets",
        "{linked}"
    );
    assert_eq!(
        linked_node["diagrams"][0]["url"],
        format!("https://arconis.ahara.io/#room={room_id}&item=streets")
    );

    let rest_child: Value = h
        .client
        .get(format!("{}/api/plan-nodes/{child_id}", h.base))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(rest_child["diagrams"], linked_node["diagrams"]);

    let discovered = call("list_repo_arconis_diagrams", json!({"repo": "alpha"})).await;
    assert_eq!(
        discovered["result"]["structuredContent"]["diagrams"],
        json!([diagram, terminal_diagram])
    );

    let detached = call(
        "detach_arconis_diagram",
        json!({"node_id": child_id, "workspace_id": workspace_id}),
    )
    .await;
    assert_eq!(detached["result"]["isError"], false, "{detached}");
    assert!(detached["result"]["structuredContent"]["node"]
        .get("diagrams")
        .is_none());

    let discovered_again = call("list_repo_arconis_diagrams", json!({"repo": "alpha"})).await;
    assert_eq!(
        discovered_again["result"]["structuredContent"]["diagrams"],
        json!([diagram, terminal_diagram])
    );

    let upload = tools.iter().find(|t| t["name"] == "upload_file").unwrap();
    let delete = tools
        .iter()
        .find(|t| t["name"] == "delete_data_set")
        .unwrap();
    assert_eq!(delete["annotations"]["destructiveHint"], true);
    assert_eq!(delete["annotations"]["readOnlyHint"], false);
    assert_eq!(upload["_meta"]["openai/fileParams"], json!(["file"]));
    let file_schema = &upload["inputSchema"]["$defs"]["ChatFile"];
    for field in ["file_id", "download_url", "file_name", "mime_type"] {
        assert!(
            file_schema["properties"].get(field).is_some(),
            "{file_schema}"
        );
    }
    assert_eq!(file_schema["required"].as_array().unwrap().len(), 2);
    let oversize = request()
        .bearer_auth(&token)
        .json(&json!({"jsonrpc":"2.0","id":21,
        "method":"tools/call","params":{"name":"create_plan_node","arguments":{"repo":"alpha",
        "title":"must not be created","body":"x".repeat(256 * 1024)}}}))
        .send()
        .await
        .unwrap();
    assert_eq!(oversize.status(), 413);
    verify_documents_and_transfer(&h, call).await;
    server.abort();
    issuer_task.abort();
    restore_env("SULION_SECRET_BROKER_URL", broker_url);
    restore_env("SULION_SECRET_BROKER_REGISTRATION_TOKEN", broker_token);
}

async fn verify_documents_and_transfer<F, R>(h: &Harness, rpc: F)
where
    F: Fn(&str, Value) -> R,
    R: std::future::Future<Output = Value>,
{
    let root = h.repos_root().join("product");
    std::fs::create_dir(&root).unwrap();
    let path = "docs/process.dataset.json";
    let doc = |mut args: Value| {
        args["repo"] = json!("product");
        args["path"] = json!(path);
        args
    };
    let success = |reply: Value| {
        assert_eq!(reply["result"]["isError"], false, "{reply}");
        reply["result"]["structuredContent"].clone()
    };
    let schema = json!({"keys":["process","map"],"fields":{
        "process":{"type":"string"},"map":{"type":"string","allowed":["World","Region"]},
        "strategy":{"type":"string"},"priority":{"type":"integer"}}});
    success(rpc("define_data_set", doc(json!({"schema":schema}))).await);
    success(
        rpc(
            "fill_data_set_items",
            doc(json!({"items":[{"process":"water","map":"Region"},
        {"process":"water","map":"World","strategy":"x".repeat(70_000)}]})),
        )
        .await,
    );
    assert_eq!(
        success(rpc("list_data_sets", json!({"repo":"product"})).await)["paths"],
        json!([path])
    );
    let gaps = success(rpc("read_data_set", doc(json!({"missing":["strategy"]}))).await);
    assert_eq!(gaps["total"], 1);
    let stale = gaps["revisions"][0].clone();
    let current = std::fs::read_to_string(root.join(path)).unwrap();
    let mut document: Value = serde_json::from_str(&current).unwrap();
    document["items"][0]["strategy"] = json!("An editor's manual change");
    std::fs::write(
        root.join(path),
        serde_json::to_vec_pretty(&document).unwrap(),
    )
    .unwrap();
    let reject = rpc(
        "fill_data_set_items",
        doc(
            json!({"expected":[{"key":{"process":"water","map":"Region"},"revision":stale}],
        "items":[{"process":"water","map":"Region","priority":3}]}),
        ),
    )
    .await;
    assert_eq!(reject["result"]["isError"], true);
    let failed = rpc(
        "fill_data_set_items",
        doc(
            json!({"items":[{"process":"water","map":"World","priority":2},
        {"process":"water","map":"Region","priority":"urgent"}]}),
        ),
    )
    .await;
    assert_eq!(failed["result"]["isError"], true);
    let saved = success(
        rpc(
            "read_data_set",
            doc(json!({"where":{"map":"World"},"columns":["priority"]})),
        )
        .await,
    );
    assert!(saved["items"][0].get("priority").is_none());
    success(
        rpc(
            "import_data_set",
            doc(json!({"format":"csv","data":"process,map,priority\nwater,Region,3\n"})),
        )
        .await,
    );
    let saved = success(
        rpc(
            "export_data_set",
            doc(json!({"format":"jsonl","where":{"map":"Region"}})),
        )
        .await,
    );
    let row: Value = serde_json::from_str(saved["data"].as_str().unwrap()).unwrap();
    assert_eq!(row["strategy"], "An editor's manual change");
    assert_eq!(row["priority"], 3);
    let dataset_cli = |args: &[&str]| {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_sulion"))
            .arg("dataset")
            .arg("-C")
            .arg(&root)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    };
    assert!(dataset_cli(&["read", path, "--where", "map=Region"]).contains("priority: 3"));
    dataset_cli(&[
        "set",
        path,
        "map=Region",
        "process=water",
        "priority=4",
        "--row",
        "map=World",
        "process=water",
        "strategy",
    ]);
    let cross_read = success(rpc("read_data_set", doc(json!({"missing":["strategy"]}))).await);
    assert_eq!(
        cross_read["items"],
        json!([{"process":"water","map":"World"}])
    );
    let csv = dataset_cli(&[
        "export",
        path,
        "--format",
        "csv",
        "--where",
        "map=Region",
        "--column",
        "priority",
    ]);
    assert_eq!(
        csv.lines().collect::<Vec<_>>(),
        ["process,map,priority", "water,Region,4"]
    );
    let deleted = success(rpc("delete_data_set", doc(json!({}))).await);
    assert_eq!(deleted, json!({"path":path,"deleted":true}));
    assert!(dataset_cli(&["list"]).is_empty());
    success(rpc("define_data_set", doc(json!({"schema":schema}))).await);
    dataset_cli(&["delete", path]);
    assert_eq!(
        success(rpc("list_data_sets", json!({"repo":"product"})).await)["paths"],
        json!([])
    );
    assert!(h
        .state
        .upload_store
        .set(sulion::uploads::store::StagingStore::for_test())
        .is_ok());
    let grant = success(
        rpc(
            "begin_file_upload",
            json!({"repo":"product","directory":"docs","filename":"table.csv",
        "size":65536,"checksum":"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="}),
        )
        .await,
    );
    assert!(grant["grant"]["url"]
        .as_str()
        .unwrap()
        .contains("X-Amz-Signature"));
    let refused = rpc(
        "upload_file",
        json!({"repo":"product","file":{"file_name":"a.csv","file_id":"fixture",
        "download_url":"https://example.org/file"}}),
    )
    .await;
    assert_eq!(refused["result"]["isError"], true);
}

#[test]
fn terminal_dataset_batches_and_filtered_exports_preserve_requirements() {
    let checkout = tempfile::tempdir().unwrap();
    let source = tempfile::tempdir().unwrap();
    let run = |command: &str, args: &[&str], ok: bool| {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_sulion"))
            .current_dir(checkout.path())
            .arg(command)
            .args(args)
            .output()
            .unwrap();
        assert_eq!(
            output.status.success(),
            ok,
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    };
    let path = "docs/process.dataset.json";
    run(
        "dataset",
        &[
            "define",
            path,
            "--key",
            "Process ID",
            "--field",
            "Process ID=string",
            "--field",
            "Priority=integer",
            "--field",
            "Map=string",
            "--allow",
            "Map=World",
        ],
        true,
    );
    let input = source.path().join("rows.csv");
    let mut csv = String::from("Process ID,Priority,Map\n");
    for i in 0..30 {
        csv.push_str(&format!("{i:03},1,World\n"));
    }
    std::fs::write(&input, csv).unwrap();
    run(
        "upload",
        &[input.to_str().unwrap(), "docs/source.csv"],
        true,
    );
    run("dataset", &["import", path, "docs/source.csv"], true);
    let exported = run(
        "dataset",
        &[
            "export",
            path,
            "--format",
            "csv",
            "--where",
            "Map=World",
            "--column",
            "Priority",
        ],
        true,
    );
    assert_eq!(exported.lines().count(), 31);
    assert!(exported.starts_with("Process ID,Priority\r\n000,1\r\n"));
    let baseline = run(
        "dataset",
        &["read", path, "--where", "Process ID=001", "--json"],
        true,
    );
    std::fs::write(checkout.path().join("baseline.json"), baseline).unwrap();
    run(
        "dataset",
        &[
            "set",
            path,
            "Process ID=001",
            "Priority=2",
            "--if-unchanged",
            "baseline.json",
        ],
        true,
    );
    let before = std::fs::read(checkout.path().join(path)).unwrap();
    run(
        "dataset",
        &[
            "set",
            path,
            "Process ID=001",
            "Priority=3",
            "--if-unchanged",
            "baseline.json",
        ],
        false,
    );
    run(
        "dataset",
        &[
            "set",
            path,
            "Process ID=001",
            "Priority=3",
            "--row",
            "Process ID=002",
            "Map=Ocean",
        ],
        false,
    );
    assert_eq!(before, std::fs::read(checkout.path().join(path)).unwrap());
    let link = "linked.dataset.json";
    std::os::unix::fs::symlink(checkout.path().join(path), checkout.path().join(link)).unwrap();
    run("dataset", &["delete", link], false);
    run("dataset", &["delete", "../outside.dataset.json"], false);
    run("dataset", &["delete", "docs/source.csv"], false);
    assert_eq!(before, std::fs::read(checkout.path().join(path)).unwrap());
    run("dataset", &["delete", path], true);
    run("dataset", &["delete", path], false);
    assert!(!checkout.path().join(path).exists());
    assert!(checkout.path().join("docs/source.csv").is_file());
}

async fn verify_terminal_handoff(
    h: &Harness,
    root_id: &str,
    boundary_id: &str,
    child_id: &str,
) -> Value {
    let directory = tempfile::tempdir().unwrap();
    let pty = insert_test_pty(&h.state.pool, "alpha", directory.path()).await;
    let socket = directory.path().join("correlate.sock");
    let server = tokio::spawn(sulion::correlate::run(h.state.pool.clone(), socket.clone()));
    tokio::time::timeout(Duration::from_secs(5), async {
        while !socket.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let cli = |args: &[&str]| {
        let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_sulion"));
        command
            .args(["plan", "--json"])
            .args(args)
            .env("SULION_PTY_ID", pty.to_string())
            .env("SULION_CORRELATE_SOCK", &socket);
        async move {
            let output = command.output().await.unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            serde_json::from_slice::<Value>(&output.stdout).unwrap()
        }
    };
    cli(&["attach", "City design"]).await;
    let resumed = cli(&["current"]).await;
    assert_eq!(resumed["id"], root_id);
    assert_eq!(resumed["body"], "Refine city fabric");

    let saved = cli(&[
        "entry",
        "edit",
        boundary_id,
        "--text",
        "Keep existing refinement loop intact",
    ])
    .await;
    assert_eq!(saved["id"], boundary_id);
    assert_eq!(saved["text"], "Keep existing refinement loop intact");

    let revised = cli(&[
        "edit",
        child_id,
        "--body",
        "Extend the current producer and consume the field",
    ])
    .await;
    assert_eq!(revised["id"], child_id);
    assert_eq!(revised["acceptance"], "Streets connect cleanly");
    assert_eq!(
        revised["body"],
        "Extend the current producer and consume the field"
    );

    let workspace = directory.path().join("workspace.json");
    let room = "b".repeat(48);
    let diagram = json!({"workspace_id": Uuid::new_v4(), "room_id": room, "title": "Road network"});
    std::fs::write(
        &workspace,
        json!({"structuredContent": diagram}).to_string(),
    )
    .unwrap();
    let registered = cli(&["diagram", "register", workspace.to_str().unwrap()]).await;
    let url = registered["diagram"]["url"].as_str().unwrap();
    let registry = cli(&["diagram", "list"]).await;
    assert!(registry["diagrams"]
        .as_array()
        .unwrap()
        .contains(&registered["diagram"]));
    let linked = cli(&[
        "diagram",
        "attach",
        "Road network",
        "--node",
        child_id,
        "--object",
        &format!("{url}&item=roads"),
    ])
    .await;
    assert_eq!(linked["diagrams"][0]["object_id"], "roads");
    let detached = cli(&["diagram", "detach", url, "--node", child_id]).await;
    assert!(detached.get("diagrams").is_none());
    server.abort();
    registered["diagram"].clone()
}
