use super::*;

fn project_command(command: &str) -> (Value, Option<String>, Option<OperationCategory>) {
    let mut input = json!({"command": command});
    let mut kind = Some("bash".into());
    let mut category = Some(OperationCategory::Utility);
    project(&mut input, &mut kind, &mut category);
    (input, kind, category)
}

#[test]
fn uses_cli_argument_grammar_for_edit_and_node_metadata() {
    let node_id = "11111111-1111-4111-8111-111111111111";
    let (input, kind, category) = project_command(&format!(
        "sulion plan edit {node_id} --state done --note 'Ready; keep tests'"
    ));
    assert_eq!(kind.as_deref(), Some("sulion_plan"));
    assert_eq!(category, Some(OperationCategory::Plan));
    assert_eq!(
        input["plan_commands"][0],
        json!({
            "action": "edit",
            "node_id": node_id,
            "state": "done",
            "note": "Ready; keep tests"
        })
    );

    let (input, _, _) = project_command(
        "sulion plan add 'Ship \"plans\"' --size m --state ready --role implementer",
    );
    let metadata = &input["plan_commands"][0];
    assert_eq!(metadata["action"], "add");
    assert_eq!(metadata["kind"], "task");
    assert_eq!(metadata["title"], "Ship \"plans\"");
    assert_eq!(metadata["size"], "m");
    assert_eq!(metadata["state"], "ready");
    assert_eq!(metadata["assigned_role"], "implementer");

    let (input, _, _) =
        project_command("sulion plan add 'Distance Drawing' --kind capability --state active");
    assert_eq!(
        input["plan_commands"][0],
        json!({
            "action": "add",
            "kind": "capability",
            "title": "Distance Drawing",
            "state": "active"
        })
    );

    let (input, _, _) = project_command(&format!(
        "sulion plan edit {node_id} --kind capability --state active"
    ));
    assert_eq!(
        input["plan_commands"][0],
        json!({
            "action": "edit",
            "node_id": node_id,
            "kind": "capability",
            "state": "active"
        })
    );
}

#[test]
fn recognizes_wrappers_paths_assignments_and_canonical_commands() {
    let node_id = "11111111-1111-4111-8111-111111111111";
    let dep_id = "22222222-2222-4222-8222-222222222222";
    for command in [
        "SULION_REPO_NAME=sulion /opt/sulion/bin/sulion plan --json tree --all",
        "env SULION_REPO_NAME=sulion command sulion plan ready",
        "with-cred -- sulion plan show",
        "timeout 5 sulion plan history",
        "cd /repo && sulion plan questions",
        &format!("sulion plan move {node_id} --under root --after start"),
        &format!("sulion plan depend {node_id} --on {dep_id}"),
        &format!("sulion plan basis {node_id} {dep_id}"),
        &format!("sulion plan evidence {node_id} 'cargo test passed' --ref ci#42"),
        &format!("sulion plan attach {node_id}"),
        "sulion plan detach",
        &format!("sulion plan dispatch {node_id} --agent claude --role implementer"),
        "sulion plan workers",
        &format!("sulion plan worker status {node_id}"),
        &format!("sulion plan worker interrupt {node_id}"),
        &format!("sulion plan integrate {node_id} --note 'Merged cleanly'"),
        "sulion plan diagram list",
    ] {
        let (input, kind, _) = project_command(command);
        assert_eq!(kind.as_deref(), Some("sulion_plan"), "{command}: {input}");
    }
}

#[test]
fn preserves_entry_patch_dispatch_and_diagram_metadata() {
    let node_id = "11111111-1111-4111-8111-111111111111";
    let (input, _, _) =
        project_command("sulion plan entry add boundary 'LAN only' --attribution user_correction");
    let metadata = &input["plan_commands"][0];
    assert_eq!(metadata["action"], "entry add");
    assert_eq!(metadata["kind"], "boundary");
    assert_eq!(metadata["text"], "LAN only");
    assert_eq!(metadata["attribution"], "user_correction");

    let (input, _, _) = project_command(&format!(
        "sulion plan dispatch {node_id} --agent codex --role reviewer"
    ));
    let metadata = &input["plan_commands"][0];
    assert_eq!(metadata["action"], "dispatch");
    assert_eq!(metadata["node_id"], node_id);
    assert_eq!(metadata["agent"], "codex");
    assert_eq!(metadata["role"], "reviewer");

    let (input, _, _) = project_command(
        r#"sulion plan patch '{"reason":"Batch add","operations":[{"op":"create_node","title":"Task A"}]}'"#,
    );
    let metadata = &input["plan_commands"][0];
    assert_eq!(metadata["action"], "patch");
    assert_eq!(metadata["note"], "Batch add");
    assert_eq!(metadata["operation_count"], 1);

    let (input, _, _) = project_command(&format!(
        "sulion plan diagram attach --node {node_id} --workspace 22222222-2222-4222-8222-222222222222 --object box_1"
    ));
    let metadata = &input["plan_commands"][0];
    assert_eq!(metadata["action"], "diagram attach");
    assert_eq!(metadata["node_id"], node_id);
    assert_eq!(metadata["object_id"], "box_1");
}

#[test]
fn ignores_quoted_examples_comments_and_uninvoked_functions() {
    for command in [
        "echo 'sulion plan edit --state done'",
        "rg 'sulion plan' docs",
        "# sulion plan edit --state done\ncat docs/plans.md",
        "f() { sulion plan edit --state done; }",
        "cat <<'EOF'\nsulion plan edit --state done\nEOF",
    ] {
        let (input, kind, category) = project_command(command);
        assert!(input.get("plan_commands").is_none(), "{command}: {input}");
        assert_eq!(kind.as_deref(), Some("bash"));
        assert_eq!(category, Some(OperationCategory::Utility));
    }
}

#[test]
fn retains_other_operations_in_mixed_shell_and_code_mode_batches() {
    let (input, kind, _) = project_command("sulion plan show && git status --short");
    assert_eq!(kind.as_deref(), Some("bash"));
    assert_eq!(input["plan_commands"][0]["action"], "show");
    let mut input = json!({"command":"sulion plan show && git status", "operations":[
        {"name":"sulion","input":{"cmd":"sulion plan show"}},
        {"name":"git","input":{"cmd":"git status"}}
    ]});
    let original = input["operations"].clone();
    let mut kind = Some("parallel".into());
    let mut category = Some(OperationCategory::Workflow);
    assert!(project(&mut input, &mut kind, &mut category));
    assert_eq!(kind.as_deref(), Some("parallel"));
    assert_eq!(input["operations"], original);
    assert_eq!(input["plan_commands"].as_array().unwrap().len(), 1);
}

#[test]
fn parses_each_plan_invocation_and_preserves_dynamic_arguments_as_raw_evidence() {
    let (input, kind, _) =
        project_command("sulion plan tree; sulion plan edit --state done --note ok");
    assert_eq!(kind.as_deref(), Some("sulion_plan"));
    assert_eq!(input["plan_commands"].as_array().unwrap().len(), 2);

    let (input, _, _) =
        project_command("sulion plan entry add \"$kind\" \"$text\" --rationale \"$(date)\"");
    assert_eq!(input["plan_commands"][0], json!({"action": "entry add"}));

    let (input, _, _) = project_command("sulion plan \"$action\" --state done");
    assert_eq!(input["plan_commands"][0], json!({"action": "unknown"}));

    let (input, _, _) =
        project_command("sulion plan worker \"$sub\" 11111111-1111-4111-8111-111111111111");
    assert_eq!(input["plan_commands"][0], json!({"action": "worker"}));
}

#[test]
fn preserves_metadata_when_node_refs_are_short_prefixes_or_root_indices() {
    let (input, kind, _) =
        project_command("sulion plan edit a1b2c3 --state done --note 'All checks pass' --size m");
    assert_eq!(kind.as_deref(), Some("sulion_plan"));
    assert_eq!(
        input["plan_commands"][0],
        json!({
            "action": "edit",
            "node_id": "a1b2c3",
            "state": "done",
            "note": "All checks pass",
            "size": "m"
        })
    );

    let (input, _, _) = project_command(
        "sulion plan add 'Implement API' --under '#1' --size l --state ready --role backend",
    );
    assert_eq!(
        input["plan_commands"][0],
        json!({
            "action": "add",
            "kind": "task",
            "title": "Implement API",
            "parent_id": "#1",
            "size": "l",
            "state": "ready",
            "assigned_role": "backend"
        })
    );

    let (input, _, _) = project_command("sulion plan edit a1b2c3 --kind capability --state active");
    assert_eq!(
        input["plan_commands"][0],
        json!({
            "action": "edit",
            "node_id": "a1b2c3",
            "kind": "capability",
            "state": "active"
        })
    );

    let (input, _, _) =
        project_command("sulion plan dispatch '#1' --agent codex --role implementer");
    assert_eq!(
        input["plan_commands"][0],
        json!({
            "action": "dispatch",
            "node_id": "#1",
            "agent": "codex",
            "role": "implementer"
        })
    );

    let (input, _, _) = project_command("sulion plan depend a1b2c3 --on d4e5f6");
    assert_eq!(
        input["plan_commands"][0],
        json!({
            "action": "depend",
            "node_id": "a1b2c3",
            "depends_on_id": "d4e5f6"
        })
    );

    let (input, _, _) = project_command("sulion plan move a1b2c3 --under root --after b2c3d4");
    assert_eq!(
        input["plan_commands"][0],
        json!({
            "action": "move",
            "node_id": "a1b2c3",
            "to_root": true,
            "after_sibling_id": "b2c3d4"
        })
    );

    let (input, _, _) = project_command("sulion plan evidence '#1' 'cargo test passed' --ref ci#9");
    assert_eq!(
        input["plan_commands"][0],
        json!({
            "action": "evidence",
            "node_id": "#1",
            "observation": "cargo test passed",
            "reference": "ci#9"
        })
    );
}
