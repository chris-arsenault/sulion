use serde_json::{json, Value};

use super::*;

fn parse_claude(v: Value) -> CanonicalEvent {
    ClaudeParser.parse(&v)
}

fn parse_codex(v: Value) -> CanonicalEvent {
    CodexParser.parse(&v)
}

#[test]
fn transcript_json_distinguishes_nuls_from_literal_escapes_and_preserves_fields() {
    let raw = r#"[{"a\u0000":"left\u0000right","a␀":"literal","source":"\\u0000"}]"#;
    let parsed = parse_transcript_json(raw.as_bytes()).unwrap();
    assert_eq!(
        parsed,
        json!([{"a␀␀":"left␀right","a␀":"literal","source":r"\u0000"}])
    );
}

#[test]
fn encoded_tool_arguments_cannot_reintroduce_nuls() {
    let command = r#""a\u0000b""#;
    let antigravity = AntigravityParser.parse(&json!({
        "source":"MODEL", "type":"PLANNER_RESPONSE", "step_index":1,
        "tool_calls":[{"name":"run_command","args":{"CommandLine":command}}]
    }));
    let codex = parse_codex(json!({
        "type":"response_item",
        "payload":{"type":"function_call","name":"shell","call_id":"call-1",
            "arguments":r#"{"command":"a\u0000b"}"#}
    }));
    for event in [antigravity, codex] {
        assert_eq!(
            event.blocks[0].tool_input.as_ref().unwrap()["command"],
            "a␀b"
        );
    }
}

#[test]
fn tool_names_canonicalise() {
    assert_eq!(canonicalize_tool_name("Read"), "read");
    assert_eq!(canonicalize_tool_name("Edit"), "edit");
    assert_eq!(canonicalize_tool_name("MultiEdit"), "multi_edit");
    assert_eq!(canonicalize_tool_name("read_file"), "read");
    assert_eq!(canonicalize_tool_name("apply_patch"), "apply_patch");
    assert_eq!(canonicalize_tool_name("Bash"), "bash");
    assert_eq!(canonicalize_tool_name("WebFetch"), "web_fetch");
    // Unknown → snake_case
    assert_eq!(canonicalize_tool_name("SomeNewThing"), "some_new_thing");
    assert_eq!(canonicalize_tool_name("custom-tool"), "custom_tool");
    assert_eq!(canonicalize_tool_name("already_snake"), "already_snake");
}

#[test]
fn claude_user_text_string_content() {
    let ev = parse_claude(json!({
        "type": "user",
        "message": { "role": "user", "content": "hello world" }
    }));
    assert_eq!(ev.speaker, Speaker::User);
    assert_eq!(ev.content_kind, ContentKind::Text);
    assert_eq!(ev.blocks.len(), 1);
    assert_eq!(ev.blocks[0].kind, BlockKind::Text);
    assert_eq!(ev.blocks[0].text.as_deref(), Some("hello world"));
}

#[test]
fn claude_compaction_is_maintenance_even_with_human_origin() {
    for content in [json!("summary"), json!([{"type":"text","text":"summary"}])] {
        let event = parse_claude(json!({
            "type":"user", "uuid":"summary-1", "parentUuid":"boundary-1",
            "isCompactSummary":true, "isVisibleInTranscriptOnly":true,
            "turnOrigin":"human", "message":{"role":"user","content":content}
        }));
        assert_eq!(event.speaker, Speaker::System);
        assert!(event.is_meta);
        assert_eq!(event.subtype.as_deref(), Some("compact_summary"));
        assert_eq!(event.event_uuid.as_deref(), Some("summary-1"));
        assert_eq!(event.parent_event_uuid.as_deref(), Some("boundary-1"));
        assert_eq!(event.blocks[0].text.as_deref(), Some("summary"));
    }
    for (subtype, content, expected) in [
        (
            "compact_boundary",
            "Conversation compacted",
            "compact_boundary",
        ),
        (
            "informational",
            "Compacted while idle, before the prompt cache expired",
            "compact_status",
        ),
    ] {
        let event = parse_claude(json!({"type":"system","subtype":subtype,
            "content":content,"isMeta":false}));
        assert_eq!(event.speaker, Speaker::System);
        assert!(event.is_meta);
        assert_eq!(event.subtype.as_deref(), Some(expected));
        assert_eq!(event.blocks[0].text.as_deref(), Some(content));
    }
}

#[test]
fn claude_assistant_text_array() {
    let ev = parse_claude(json!({
        "type": "assistant",
        "message": { "role": "assistant", "content": [
            { "type": "text", "text": "first" },
            { "type": "text", "text": "second" }
        ]}
    }));
    assert_eq!(ev.speaker, Speaker::Assistant);
    assert_eq!(ev.content_kind, ContentKind::Text);
    assert_eq!(ev.blocks.len(), 2);
    assert_eq!(ev.blocks[0].text.as_deref(), Some("first"));
    assert_eq!(ev.blocks[1].text.as_deref(), Some("second"));
    assert_eq!(ev.blocks[1].ord, 1);
}

#[test]
fn claude_tool_use_canonical_name_applied() {
    let ev = parse_claude(json!({
        "type": "assistant",
        "message": { "role": "assistant", "content": [
            { "type": "tool_use", "id": "t1", "name": "Read",
              "input": { "file_path": "/a/b.rs" }}
        ]}
    }));
    assert_eq!(ev.content_kind, ContentKind::ToolUse);
    let b = &ev.blocks[0];
    assert_eq!(b.kind, BlockKind::ToolUse);
    assert_eq!(b.tool_id.as_deref(), Some("t1"));
    assert_eq!(b.tool_name.as_deref(), Some("Read"));
    assert_eq!(b.tool_name_canonical.as_deref(), Some("read"));
    assert_eq!(
        b.tool_input
            .as_ref()
            .and_then(|v| v.get("path"))
            .and_then(|v| v.as_str()),
        Some("/a/b.rs")
    );
}

#[test]
fn claude_event_metadata_is_canonicalised() {
    let ev = parse_claude(json!({
        "type": "system",
        "uuid": "ev-1",
        "parentUuid": "ev-0",
        "tool_use_id": "task-1",
        "isSidechain": true,
        "isMeta": true,
        "subtype": "permission-mode"
    }));
    assert_eq!(ev.event_uuid.as_deref(), Some("ev-1"));
    assert_eq!(ev.parent_event_uuid.as_deref(), Some("ev-0"));
    assert_eq!(ev.related_tool_use_id.as_deref(), Some("task-1"));
    assert!(ev.is_sidechain);
    assert!(ev.is_meta);
    assert_eq!(ev.subtype.as_deref(), Some("permission-mode"));
}

#[test]
fn claude_tool_result_is_error_and_text_variants() {
    // string content
    let ev = parse_claude(json!({
        "type": "user",
        "message": { "role": "user", "content": [
            { "type": "tool_result", "tool_use_id": "t1", "content": "out",
              "is_error": false }
        ]}
    }));
    assert_eq!(ev.content_kind, ContentKind::ToolResult);
    assert_eq!(ev.blocks[0].kind, BlockKind::ToolResult);
    assert_eq!(ev.blocks[0].text.as_deref(), Some("out"));
    assert_eq!(ev.blocks[0].is_error, Some(false));

    // array content
    let ev = parse_claude(json!({
        "type": "user",
        "message": { "role": "user", "content": [
            { "type": "tool_result", "tool_use_id": "t2",
              "content": [
                  { "type": "text", "text": "a" },
                  { "type": "text", "text": "b" }
              ],
              "is_error": true }
        ]}
    }));
    assert_eq!(ev.blocks[0].text.as_deref(), Some("a\nb"));
    assert_eq!(ev.blocks[0].is_error, Some(true));
}

#[test]
fn claude_tool_result_attaches_canonical_payload() {
    let ev = parse_claude(json!({
        "type": "user",
        "message": { "role": "user", "content": [
            { "type": "tool_result", "tool_use_id": "edit-1", "content": "", "is_error": false }
        ]},
        "toolUseResult": {
            "filePath": "src/lib.rs",
            "oldString": "hello",
            "newString": "hello world",
            "replaceAll": true,
            "structuredPatch": [
                { "oldString": "hello", "newString": "hello world" }
            ]
        }
    }));
    let payload = ev.blocks[0].tool_output.as_ref().expect("tool output");
    assert_eq!(
        payload.get("path").and_then(|value| value.as_str()),
        Some("src/lib.rs")
    );
    assert_eq!(
        payload.get("old_text").and_then(|value| value.as_str()),
        Some("hello")
    );
    assert_eq!(
        payload.get("new_text").and_then(|value| value.as_str()),
        Some("hello world")
    );
    assert_eq!(
        payload.get("replace_all").and_then(|value| value.as_bool()),
        Some(true)
    );
    assert_eq!(
        payload
            .get("structured_patch")
            .and_then(|value| value.as_array())
            .and_then(|values| values.first())
            .and_then(|value| value.get("old_text"))
            .and_then(|value| value.as_str()),
        Some("hello")
    );
}

#[test]
fn claude_mixed_content_reports_mixed() {
    let ev = parse_claude(json!({
        "type": "assistant",
        "message": { "role": "assistant", "content": [
            { "type": "text", "text": "thinking through" },
            { "type": "tool_use", "id": "t1", "name": "Bash", "input": {"command": "ls"}},
        ]}
    }));
    assert_eq!(ev.content_kind, ContentKind::Mixed);
    assert_eq!(ev.blocks.len(), 2);
}

#[test]
fn claude_unknown_block_preserved() {
    let ev = parse_claude(json!({
        "type": "assistant",
        "message": { "role": "assistant", "content": [
            { "type": "hypothetical_future_block", "payload": { "x": 1 } }
        ]}
    }));
    assert_eq!(ev.blocks.len(), 1);
    assert_eq!(ev.blocks[0].kind, BlockKind::Unknown);
    assert!(ev.blocks[0].raw.is_some());
}

#[test]
fn claude_summary_event() {
    let ev = parse_claude(json!({
        "type": "summary",
        "summary": "compact summary text"
    }));
    assert_eq!(ev.speaker, Speaker::Summary);
    assert_eq!(ev.blocks.len(), 1);
    assert_eq!(ev.blocks[0].text.as_deref(), Some("compact summary text"));
    assert_eq!(ev.content_kind, ContentKind::Text);
}

#[test]
fn search_text_uses_canonical_tool_input() {
    let ev = parse_claude(json!({
        "type": "assistant",
        "subtype": "tool-preview",
        "message": { "role": "assistant", "content": [
            { "type": "text", "text": "reading now" },
            { "type": "tool_use", "id": "t1", "name": "Read",
              "input": { "file_path": "/tmp/a.txt", "offset": 10 }}
        ]}
    }));
    let search = ev.search_text();
    assert!(search.contains("tool-preview"));
    assert!(search.contains("reading now"));
    assert!(search.contains("read"));
    assert!(search.contains("/tmp/a.txt"));
    assert!(!search.contains("file_path"));
}

#[test]
fn codex_message_maps_to_text_blocks() {
    let ev = parse_codex(json!({
        "type": "response_item",
        "payload": {
            "type": "message",
            "role": "assistant",
            "content": [
                { "type": "output_text", "text": "a codex reply" }
            ]
        }
    }));
    assert_eq!(ev.agent, "codex");
    assert_eq!(ev.speaker, Speaker::Assistant);
    assert_eq!(ev.blocks.len(), 1);
    assert_eq!(ev.blocks[0].kind, BlockKind::Text);
    assert_eq!(ev.blocks[0].text.as_deref(), Some("a codex reply"));
}

#[test]
fn codex_top_level_kind_alias_is_accepted() {
    let ev = parse_codex(json!({
        "kind": "response_item",
        "payload": {
            "type": "message",
            "role": "assistant",
            "content": [
                { "type": "output_text", "text": "kind alias works" }
            ]
        }
    }));
    assert_eq!(ev.speaker, Speaker::Assistant);
    assert_eq!(ev.content_kind, ContentKind::Text);
    assert_eq!(ev.blocks[0].text.as_deref(), Some("kind alias works"));
}

#[test]
fn codex_function_call_and_output_map_to_tool_blocks() {
    let ev = parse_codex(json!({
        "type": "response_item",
        "payload": {
            "type": "function_call",
            "name": "exec_command",
            "call_id": "call-1",
            "arguments": "{\"cmd\":\"git status --short\",\"workdir\":\"/tmp/demo\"}"
        }
    }));
    assert_eq!(ev.speaker, Speaker::Assistant);
    assert_eq!(ev.content_kind, ContentKind::ToolUse);
    assert_eq!(ev.blocks[0].kind, BlockKind::ToolUse);
    assert_eq!(ev.blocks[0].tool_id.as_deref(), Some("call-1"));
    assert_eq!(
        ev.blocks[0].tool_name_canonical.as_deref(),
        Some("exec_command")
    );
    assert_eq!(
        ev.blocks[0]
            .tool_input
            .as_ref()
            .and_then(|v| v.get("cmd"))
            .and_then(|v| v.as_str()),
        Some("git status --short")
    );

    let ev = parse_codex(json!({
        "type": "response_item",
        "payload": {
            "type": "function_call_output",
            "call_id": "call-1",
            "output": "ok"
        }
    }));
    assert_eq!(ev.content_kind, ContentKind::ToolResult);
    assert_eq!(ev.related_tool_use_id.as_deref(), Some("call-1"));
    assert_eq!(ev.blocks[0].kind, BlockKind::ToolResult);
    assert_eq!(ev.blocks[0].tool_id.as_deref(), Some("call-1"));
    assert_eq!(ev.blocks[0].text.as_deref(), Some("ok"));
    assert_eq!(ev.blocks[0].is_error, Some(false));
}

#[test]
fn codex_code_mode_results_fail_only_on_the_script_failed_envelope() {
    let output = |first: &str| {
        parse_codex(json!({
            "type": "response_item",
            "payload": {
                "type": "custom_tool_call_output",
                "call_id": "cell",
                "output": [
                    {"type": "input_text", "text": format!("{first}\nWall time 0.0 seconds\nOutput:\n")},
                    {"type": "input_text", "text": "Script failed in quoted output"}
                ]
            }
        }))
    };
    assert_eq!(output("Script failed").blocks[0].is_error, Some(true));
    assert_eq!(output("Script completed").blocks[0].is_error, Some(false));
}

#[test]
fn codex_reasoning_and_meta_records_are_preserved() {
    let ev = parse_codex(json!({
        "type": "response_item",
        "payload": {
            "type": "reasoning",
            "summary": []
        }
    }));
    assert_eq!(ev.speaker, Speaker::Assistant);
    assert_eq!(ev.content_kind, ContentKind::Thinking);
    assert_eq!(ev.blocks[0].kind, BlockKind::Thinking);

    let ev = parse_codex(json!({
        "type": "session_meta",
        "payload": { "id": "abc" }
    }));
    assert_eq!(ev.speaker, Speaker::System);
    assert!(ev.is_meta);
    assert_eq!(ev.subtype.as_deref(), Some("session_meta"));
    assert!(ev.blocks.is_empty());
}

/// The 2026-09 Codex build emits one `token_usage_record` per model response.
/// It is plumbing like `turn_context`: no blocks, so it never reaches the
/// timeline as an unknown record.
#[test]
fn codex_token_usage_record_is_plumbing_without_blocks() {
    let ev = parse_codex(json!({
        "type": "token_usage_record",
        "payload": {
            "thread_id": "01a06181-7d4a-70a0-806e-82ae542279a0",
            "turn_id": "01a06b4f-dcfb-7091-853e-9ad2f7898713",
            "response_id": "resp_000b84651c61066e016a9a72a8bac087d09481af20f46d3130",
            "usage": {
                "input_tokens": 73428,
                "cached_input_tokens": 10880,
                "cache_write_input_tokens": 0,
                "output_tokens": 122,
                "reasoning_output_tokens": 25,
                "total_tokens": 73550
            }
        }
    }));
    assert_eq!(ev.speaker, Speaker::System);
    assert!(ev.is_meta);
    assert_eq!(ev.subtype.as_deref(), Some("token_usage_record"));
    assert!(ev.blocks.is_empty());
}

#[test]
fn claude_edit_canonicalises_to_file_edits_inout_form() {
    let ev = parse_claude(json!({
        "type": "assistant",
        "message": { "role": "assistant", "content": [
            { "type": "tool_use", "id": "t1", "name": "Edit",
              "input": {
                  "file_path": "/repo/a.rs",
                  "old_string": "hello",
                  "new_string": "hello world",
                  "replace_all": true
              }}
        ]}
    }));
    let input = ev.blocks[0]
        .tool_input
        .as_ref()
        .expect("tool_input present");
    let entries = input
        .get("file_edits")
        .and_then(Value::as_array)
        .expect("file_edits array");
    assert_eq!(entries.len(), 1);
    let e = &entries[0];
    assert_eq!(e["path"].as_str(), Some("/repo/a.rs"));
    assert_eq!(e["operation"].as_str(), Some("update"));
    assert_eq!(e["replace_all"].as_bool(), Some(true));
    assert_eq!(e["in_out"]["old_text"].as_str(), Some("hello"));
    assert_eq!(e["in_out"]["new_text"].as_str(), Some("hello world"));
    assert!(e.get("diff").is_none());
}

#[test]
fn claude_multi_edit_canonicalises_to_n_file_edits() {
    let ev = parse_claude(json!({
        "type": "assistant",
        "message": { "role": "assistant", "content": [
            { "type": "tool_use", "id": "t1", "name": "MultiEdit",
              "input": {
                  "file_path": "/repo/a.rs",
                  "edits": [
                      { "old_string": "one", "new_string": "1" },
                      { "old_string": "two", "new_string": "2", "replace_all": true }
                  ]
              }}
        ]}
    }));
    let entries = ev.blocks[0]
        .tool_input
        .as_ref()
        .and_then(|v| v.get("file_edits"))
        .and_then(Value::as_array)
        .expect("file_edits array");
    assert_eq!(entries.len(), 2);
    for entry in entries {
        assert_eq!(entry["path"].as_str(), Some("/repo/a.rs"));
        assert_eq!(entry["operation"].as_str(), Some("update"));
    }
    assert_eq!(entries[0]["in_out"]["old_text"].as_str(), Some("one"));
    assert_eq!(entries[0]["in_out"]["new_text"].as_str(), Some("1"));
    assert_eq!(entries[1]["in_out"]["old_text"].as_str(), Some("two"));
    assert_eq!(entries[1]["replace_all"].as_bool(), Some(true));
}

#[test]
fn codex_apply_patch_canonicalises_to_file_edits_diff_form() {
    let raw = concat!(
        "*** Begin Patch\n",
        "*** Update File: /repo/a.rs\n",
        "@@\n",
        "-old\n",
        "+new\n",
        " context\n",
        "@@ hint\n",
        "-x\n",
        "+y\n",
        "*** Add File: /repo/b.rs\n",
        "+line 1\n",
        "+line 2\n",
        "*** Delete File: /repo/c.rs\n",
        "*** Move File: /repo/from.rs to /repo/to.rs\n",
        "@@\n",
        "-before\n",
        "+after\n",
        "*** End Patch\n",
    );
    let ev = parse_codex(json!({
        "type": "response_item",
        "payload": {
            "type": "custom_tool_call",
            "name": "apply_patch",
            "call_id": "call-1",
            "input": raw,
        }
    }));
    let entries = ev.blocks[0]
        .tool_input
        .as_ref()
        .and_then(|v| v.get("file_edits"))
        .and_then(Value::as_array)
        .expect("file_edits array");
    assert_eq!(entries.len(), 4);

    assert_eq!(entries[0]["path"].as_str(), Some("/repo/a.rs"));
    assert_eq!(entries[0]["operation"].as_str(), Some("update"));
    let diff = entries[0]["diff"]
        .as_str()
        .expect("update entry carries a diff");
    // Verbatim pass-through: no reconstruction, no per-hunk splitting.
    // The diff contains the raw lines between directives, trailing
    // newline trimmed.
    assert!(diff.contains("@@\n-old\n+new\n context"));
    assert!(diff.contains("@@ hint\n-x\n+y"));
    assert!(entries[0].get("in_out").is_none());

    assert_eq!(entries[1]["path"].as_str(), Some("/repo/b.rs"));
    assert_eq!(entries[1]["operation"].as_str(), Some("add"));
    assert_eq!(entries[1]["diff"].as_str(), Some("+line 1\n+line 2"));

    assert_eq!(entries[2]["path"].as_str(), Some("/repo/c.rs"));
    assert_eq!(entries[2]["operation"].as_str(), Some("delete"));
    assert_eq!(entries[2]["diff"].as_str(), Some(""));

    assert_eq!(entries[3]["path"].as_str(), Some("/repo/to.rs"));
    assert_eq!(entries[3]["operation"].as_str(), Some("move"));
    assert_eq!(entries[3]["old_path"].as_str(), Some("/repo/from.rs"));
    assert_eq!(entries[3]["diff"].as_str(), Some("@@\n-before\n+after"));
}

#[test]
fn codex_exec_code_yields_joined_command_and_source() {
    let code = concat!(
        "const results = await Promise.all([\n",
        "  tools.exec_command({\"cmd\":\"git status --short\",\"workdir\":\"/repo\"}),\n",
        "  tools.exec_command({cmd:\"rg -n \\\"foo \\\\\\\"bar\\\\\\\"\\\" src\",\"yield_time_ms\":10000}),\n",
        "]);\n",
        "text(results.map(r => r.output).join(\"\\n\"));",
    );
    let ev = parse_codex(json!({
        "type": "response_item",
        "payload": {
            "type": "custom_tool_call",
            "name": "exec",
            "call_id": "call-2",
            "input": code,
        }
    }));
    let input = ev.blocks[0].tool_input.as_ref().expect("tool input");
    assert_eq!(
        input["command"].as_str(),
        Some("git status --short && rg -n \"foo \\\"bar\\\"\" src"),
    );
    assert_eq!(input["code"].as_str(), Some(code));
    assert_eq!(
        ev.blocks[0].tool_name_canonical.as_deref(),
        Some("parallel"),
    );
}

#[test]
fn codex_exec_code_only_extracts_cmd_from_exec_command_calls() {
    let code = concat!(
        "const ignored = await tools.other({cmd:\"not a shell command\"});\n",
        "const r = await tools.exec_command({workdir:\"/repo\",cmd:\"rg -n needle src\"});",
    );
    let ev = parse_codex(json!({
        "type": "response_item",
        "payload": {
            "type": "custom_tool_call",
            "name": "exec",
            "call_id": "call-3",
            "input": code,
        }
    }));
    let input = ev.blocks[0].tool_input.as_ref().expect("tool input");
    assert_eq!(input["command"].as_str(), Some("rg -n needle src"));
    assert_eq!(
        ev.blocks[0].tool_name_canonical.as_deref(),
        Some("parallel"),
    );
}

#[test]
fn codex_exec_code_projects_literal_shell_executable_as_the_operation() {
    let code = concat!(
        "const r = await tools.exec_command({cmd:\"rg -n needle src\",",
        "workdir:\"/repo\",\"yield_time_ms\":10000,max_output_tokens:4000});\n",
        "text(r.output);",
    );
    let ev = parse_codex(json!({
        "type": "response_item",
        "payload": {
            "type": "custom_tool_call",
            "name": "exec",
            "call_id": "call-rg",
            "input": code,
        }
    }));
    let input = ev.blocks[0].tool_input.as_ref().expect("tool input");
    assert_eq!(ev.blocks[0].tool_name.as_deref(), Some("exec"));
    assert_eq!(ev.blocks[0].tool_name_canonical.as_deref(), Some("rg"));
    assert_eq!(input["cmd"].as_str(), Some("rg -n needle src"));
    assert_eq!(input["workdir"].as_str(), Some("/repo"));
    assert_eq!(input["code"].as_str(), Some(code));
}

#[test]
fn codex_exec_code_projects_nested_tool_and_web_action_shapes() {
    let update = parse_codex(json!({
        "type": "response_item",
        "payload": {
            "type": "custom_tool_call",
            "name": "exec",
            "call_id": "call-plan",
            "input": "const r = await tools.update_plan({plan:[{step:\"Inspect\",status:\"in_progress\"}]}); text(r);",
        }
    }));
    assert_eq!(
        update.blocks[0].tool_name_canonical.as_deref(),
        Some("update_plan"),
    );
    assert_eq!(
        update.blocks[0].tool_input.as_ref().unwrap()["plan"][0]["step"].as_str(),
        Some("Inspect"),
    );

    let web = parse_codex(json!({
        "type": "response_item",
        "payload": {
            "type": "custom_tool_call",
            "name": "exec",
            "call_id": "call-web",
            "input": "const r = await tools.web__run({search_query:[{q:\"Rust tree-sitter\"}],response_length:\"short\"}); text(r);",
        }
    }));
    assert_eq!(
        web.blocks[0].tool_name_canonical.as_deref(),
        Some("search_query"),
    );
    assert_eq!(
        web.blocks[0].tool_input.as_ref().unwrap()["search_query"][0]["q"].as_str(),
        Some("Rust tree-sitter"),
    );
}

#[test]
fn codex_exec_code_extracts_embedded_patches_as_file_edits() {
    let code = concat!(
        "const patch = \"*** Begin Patch\\n",
        "*** Add File: /repo/new.rb\\n",
        "+installation :x do\\n",
        "+end\\n",
        "*** Update File: /repo/old.rb\\n",
        "@@\\n",
        "-before\\n",
        "+after\\n",
        "*** End Patch\\n\";\n",
        "const r = await tools.apply_patch(patch);\n",
        "text(r.output);",
    );
    let ev = parse_codex(json!({
        "type": "response_item",
        "payload": {
            "type": "custom_tool_call",
            "name": "exec",
            "call_id": "call-4",
            "input": code,
        }
    }));
    let input = ev.blocks[0].tool_input.as_ref().expect("tool input");
    let edits = input["file_edits"].as_array().expect("file_edits array");
    assert_eq!(edits.len(), 2);
    assert_eq!(edits[0]["path"].as_str(), Some("/repo/new.rb"));
    assert_eq!(edits[0]["operation"].as_str(), Some("add"));
    assert_eq!(edits[1]["path"].as_str(), Some("/repo/old.rb"));
    assert_eq!(edits[1]["operation"].as_str(), Some("update"));
    assert_eq!(
        ev.blocks[0].tool_name_canonical.as_deref(),
        Some("apply_patch"),
    );
    // No shell command in this snippet.
    assert!(input.get("command").is_none());
}

/// A NUL escape decoded out of the JS source must never reach the
/// database — Postgres rejects it in TEXT and JSONB alike, and one such
/// event aborted an entire session's canonical repair.
#[test]
fn codex_exec_decoded_nul_is_stripped() {
    let ev = parse_codex(json!({
        "type": "response_item",
        "payload": {
            "type": "custom_tool_call",
            "name": "exec",
            "call_id": "call-5",
            "input": "const r = await tools.exec_command({\"cmd\":\"printf 'a\\u0000b'\"});",
        }
    }));
    let input = ev.blocks[0].tool_input.as_ref().expect("tool input");
    let command = input["cmd"].as_str().expect("command extracted");
    assert!(!command.contains('\u{0}'), "NUL survived: {command:?}");
    assert_eq!(command, "printf 'ab'");
}

#[test]
fn codex_exec_code_without_commands_keeps_only_the_source() {
    let ev = parse_codex(json!({
        "type": "response_item",
        "payload": {
            "type": "custom_tool_call",
            "name": "exec",
            "call_id": "call-3",
            "input": "text(\"no shell here\");",
        }
    }));
    let input = ev.blocks[0].tool_input.as_ref().expect("tool input");
    assert!(input.get("command").is_none());
    assert_eq!(input["code"].as_str(), Some("text(\"no shell here\");"));
}

#[test]
fn empty_thinking_still_a_thinking_block() {
    // Claude emits signature-only thinking; the frontend filters
    // these out for chip rendering, but the block must still exist
    // so other consumers (counters, future export formats) can see
    // that thinking happened.
    let ev = parse_claude(json!({
        "type": "assistant",
        "message": { "role": "assistant", "content": [
            { "type": "thinking", "thinking": "" }
        ]}
    }));
    assert_eq!(ev.blocks[0].kind, BlockKind::Thinking);
    assert_eq!(ev.blocks[0].text.as_deref(), Some(""));
}

#[test]
fn antigravity_file_and_command_tools_normalize_to_canonical_shapes() {
    let ev = AntigravityParser.parse(&json!({
        "source": "MODEL",
        "type": "PLANNER_RESPONSE",
        "step_index": 10,
        "tool_calls": [
            {
                "name": "edit_file",
                "args": {
                    "Path": "/home/sulion/repos/sulion/backend/src/lib.rs",
                    "Target": "fn old() {}",
                    "Replacement": "fn new() {}"
                }
            },
            {
                "name": "edit_file",
                "args": {
                    "Path": "/home/sulion/repos/sulion/backend/src/main.rs",
                    "Edits": [
                        { "Target": "let a = 1;", "Replacement": "let a = 2;" },
                        { "Target": "let b = 3;", "Replacement": "let b = 4;" }
                    ]
                }
            },
            {
                "name": "write_file",
                "args": {
                    "Path": "/home/sulion/repos/sulion/backend/src/new.rs",
                    "Content": "pub fn created() {}\n"
                }
            },
            {
                "name": "read_file",
                "args": {
                    "Path": "/home/sulion/repos/sulion/backend/src/lib.rs"
                }
            },
            {
                "name": "run_command",
                "args": {
                    "CommandLine": "cargo test --lib",
                    "toolSummary": "Run unit tests"
                }
            }
        ]
    }));

    assert_eq!(ev.blocks.len(), 5);

    assert_eq!(ev.blocks[0].tool_name_canonical.as_deref(), Some("edit"));
    let single_edits = ev.blocks[0].tool_input.as_ref().unwrap()["file_edits"]
        .as_array()
        .unwrap();
    assert_eq!(single_edits.len(), 1);
    assert_eq!(
        single_edits[0]["path"].as_str(),
        Some("/home/sulion/repos/sulion/backend/src/lib.rs")
    );
    assert_eq!(single_edits[0]["in_out"]["old_text"], "fn old() {}");
    assert_eq!(single_edits[0]["in_out"]["new_text"], "fn new() {}");

    assert_eq!(ev.blocks[1].tool_name_canonical.as_deref(), Some("edit"));
    let multi_edits = ev.blocks[1].tool_input.as_ref().unwrap()["file_edits"]
        .as_array()
        .unwrap();
    assert_eq!(multi_edits.len(), 2);
    assert_eq!(
        multi_edits[0]["path"].as_str(),
        Some("/home/sulion/repos/sulion/backend/src/main.rs")
    );
    assert_eq!(multi_edits[0]["in_out"]["old_text"], "let a = 1;");
    assert_eq!(multi_edits[0]["in_out"]["new_text"], "let a = 2;");
    assert_eq!(multi_edits[1]["in_out"]["old_text"], "let b = 3;");
    assert_eq!(multi_edits[1]["in_out"]["new_text"], "let b = 4;");

    assert_eq!(ev.blocks[2].tool_name_canonical.as_deref(), Some("write"));
    assert_eq!(
        ev.blocks[2].tool_input.as_ref().unwrap()["path"].as_str(),
        Some("/home/sulion/repos/sulion/backend/src/new.rs")
    );
    assert_eq!(
        ev.blocks[2].tool_input.as_ref().unwrap()["content"].as_str(),
        Some("pub fn created() {}\n")
    );

    assert_eq!(ev.blocks[3].tool_name_canonical.as_deref(), Some("read"));
    assert_eq!(
        ev.blocks[3].tool_input.as_ref().unwrap()["path"].as_str(),
        Some("/home/sulion/repos/sulion/backend/src/lib.rs")
    );

    assert_eq!(ev.blocks[4].tool_name_canonical.as_deref(), Some("bash"));
    assert_eq!(
        ev.blocks[4].tool_input.as_ref().unwrap()["command"].as_str(),
        Some("cargo test --lib")
    );
    assert_eq!(
        ev.blocks[4].tool_input.as_ref().unwrap()["description"].as_str(),
        Some("Run unit tests")
    );
}
