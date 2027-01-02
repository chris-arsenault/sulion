use std::ffi::OsString;

use anyhow::anyhow;
use serde_json::Value;
use uuid::Uuid;

use crate::correlate::{call, ControlRequest};
use crate::plans::PlanPatchInput;

mod archive;
mod diagrams;
mod display;
mod name;
mod parse;
mod reminder;
mod usage;

pub(crate) use display::print_plan_data;
pub(crate) use parse::parse_plan_request;

pub use archive::run_archive;
pub use name::run_name;
use parse::{
    parse_activity_request, parse_uuid, reject_unknown_options, take_flag, take_option, utf8_args,
};
use usage::{print_activity_usage, print_plan_help};

pub async fn run_plan(args: &[OsString]) -> anyhow::Result<i32> {
    let mut args = utf8_args(args, "plan")?;
    match crate::tenant::take_scope(&mut args)? {
        Some(scope) => crate::tenant::SCOPE.scope(scope, run_scoped(args)).await,
        None => run_scoped(args).await,
    }
}

async fn run_scoped(mut args: Vec<String>) -> anyhow::Result<i32> {
    let json = take_flag(&mut args, "--json");
    let Some(command) = args.first().cloned() else {
        print_plan_help(&[])?;
        reminder::print_attached(json).await;
        return Ok(64);
    };
    if let Some(topic) = usage::help_topic(&args) {
        let code = match print_plan_help(topic) {
            Ok(()) => 0,
            Err(err) => usage_failure(ResponseKind::Plan, &err),
        };
        reminder::print_attached(json || !topic.is_empty()).await;
        return Ok(code);
    }
    if command == "patch" && args.get(1).is_some_and(|flag| flag == "--schema") {
        if let Err(error) = reject_unknown_options(&args[2..]) {
            return Ok(plan_usage_failure("patch", &error).await);
        }
        println!(
            "{}",
            serde_json::to_string_pretty(&schemars::schema_for!(PlanPatchInput))?
        );
        reminder::print_attached(true).await;
        return Ok(0);
    }

    let topic = usage::command_topic(&args).join(" ");
    args.remove(0);

    if command == "diagram" {
        return match diagrams::run(args, json).await {
            Ok(code) => Ok(code),
            Err(error) => Ok(plan_cli_failure(&topic, error).await),
        };
    }

    if command == "patch" && args.first().is_some_and(|arg| arg == "-") {
        let payload = std::io::read_to_string(std::io::stdin().lock());
        match payload {
            Ok(payload) => args[0] = payload,
            Err(error) => return Ok(plan_usage_failure(&topic, &error.into()).await),
        }
    }

    if let Err(error) = resolve_node_args(&command, &mut args).await {
        return Ok(plan_cli_failure(&topic, error).await);
    }

    let request = match parse_plan_request(&command, &mut args) {
        Ok(request) => request,
        Err(err) => return Ok(plan_usage_failure(&topic, &err).await),
    };
    let full = matches!(command.as_str(), "current" | "show");
    reminder::run(request, json, full).await
}

#[derive(Debug)]
pub(super) enum CliError {
    Usage(anyhow::Error),
    Transport(anyhow::Error),
    Service(anyhow::Error),
}

pub(super) async fn call_data(request: ControlRequest) -> Result<Value, CliError> {
    let response = call(request).await.map_err(CliError::Transport)?;
    if !response.ok {
        return Err(CliError::Service(anyhow!(
            "{}",
            response
                .error
                .unwrap_or_else(|| "control request failed".to_string())
        )));
    }
    response
        .data
        .ok_or_else(|| CliError::Service(anyhow!("control service returned no data")))
}

pub(super) async fn resolve_node_ref(raw: &str) -> Result<Uuid, CliError> {
    if let Ok(id) = Uuid::parse_str(raw) {
        return Ok(id);
    }
    let data = call_data(ControlRequest::PlanLookup {
        query: raw.to_string(),
    })
    .await?;
    let s = data
        .as_str()
        .ok_or_else(|| CliError::Service(anyhow!("missing node ID in lookup response")))?;
    parse_uuid(s, "node id").map_err(CliError::Service)
}

async fn resolve_opt_flag(
    args: &mut [String],
    flag: &str,
    skip_keyword: Option<&str>,
) -> Result<(), CliError> {
    if let Some(index) = args.iter().position(|arg| arg == flag) {
        if let Some(val) = args.get_mut(index + 1) {
            if !val.starts_with('-') && skip_keyword != Some(val.as_str()) {
                let id = resolve_node_ref(val).await?;
                *val = id.to_string();
            }
        }
    }
    Ok(())
}

/// Find the indices of positional arguments (skipping option flags and their values).
fn positional_indices(args: &[String], bool_flags: &[&str]) -> Vec<usize> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if arg.starts_with('-') {
            if bool_flags.contains(&arg.as_str()) {
                i += 1;
            } else {
                i += 2;
            }
        } else {
            out.push(i);
            i += 1;
        }
    }
    out
}

async fn resolve_node_args(command: &str, args: &mut [String]) -> Result<(), CliError> {
    match command {
        "tree" => {
            resolve_opt_flag(args, "--node", None).await?;
            let pos = positional_indices(args, &["--all"]);
            if let Some(&idx) = pos.first() {
                args[idx] = resolve_node_ref(&args[idx]).await?.to_string();
            }
        }
        "show" | "history" | "attach" | "detach" | "ready" | "questions" | "workers" => {
            resolve_opt_flag(args, "--node", None).await?;
            resolve_opt_flag(args, "--root", None).await?;
            let pos = positional_indices(args, &[]);
            if let Some(&idx) = pos.first() {
                args[idx] = resolve_node_ref(&args[idx]).await?.to_string();
            }
        }
        "add" => {
            resolve_opt_flag(args, "--under", None).await?;
        }
        "edit" => {
            resolve_opt_flag(args, "--node", None).await?;
            resolve_opt_flag(args, "--superseded-by", None).await?;
            let pos = positional_indices(args, &[]);
            if let Some(&idx) = pos.first() {
                args[idx] = resolve_node_ref(&args[idx]).await?.to_string();
            }
        }
        "move" => {
            resolve_opt_flag(args, "--under", Some("root")).await?;
            resolve_opt_flag(args, "--after", Some("start")).await?;
            let pos = positional_indices(args, &[]);
            if let Some(&idx) = pos.first() {
                args[idx] = resolve_node_ref(&args[idx]).await?.to_string();
            }
        }
        "depend" => {
            resolve_opt_flag(args, "--on", None).await?;
            resolve_opt_flag(args, "--remove", None).await?;
            let pos = positional_indices(args, &[]);
            if let Some(&idx) = pos.first() {
                args[idx] = resolve_node_ref(&args[idx]).await?.to_string();
            }
        }
        "entry" => {
            resolve_opt_flag(args, "--node", None).await?;
        }
        "basis" => {
            let pos = positional_indices(args, &["--clear"]);
            if let Some(&idx) = pos.first() {
                args[idx] = resolve_node_ref(&args[idx]).await?.to_string();
            }
        }
        "evidence" => {
            resolve_opt_flag(args, "--node", None).await?;
            let has_node_flag = args.iter().any(|a| a == "--node");
            if !has_node_flag {
                let pos = positional_indices(args, &[]);
                if pos.len() >= 2 {
                    let idx = pos[0];
                    args[idx] = resolve_node_ref(&args[idx]).await?.to_string();
                }
            }
        }
        "dispatch" | "integrate" => {
            let pos = positional_indices(args, &[]);
            if let Some(&idx) = pos.first() {
                args[idx] = resolve_node_ref(&args[idx]).await?.to_string();
            }
        }
        _ => {}
    }
    Ok(())
}

async fn plan_cli_failure(topic: &str, error: CliError) -> i32 {
    match error {
        CliError::Usage(err) => plan_usage_failure(topic, &err).await,
        CliError::Transport(err) => {
            eprintln!("sulion plan: {err}\nnext: sulion plan help");
            65
        }
        CliError::Service(err) => {
            eprintln!("sulion plan: {err}\nnext: sulion plan tree --all");
            reminder::print_attached(true).await;
            66
        }
    }
}

async fn plan_usage_failure(topic: &str, error: &anyhow::Error) -> i32 {
    eprintln!("sulion plan: {error}\nnext: sulion plan help {topic}");
    reminder::print_attached(true).await;
    64
}

pub async fn run_activity(args: &[OsString]) -> anyhow::Result<i32> {
    let mut args = utf8_args(args, "activity")?;
    let json = take_flag(&mut args, "--json");
    let Some(command) = args.first().cloned() else {
        print_activity_usage();
        return Ok(64);
    };
    if matches!(command.as_str(), "help" | "-h" | "--help") {
        print_activity_usage();
        return Ok(0);
    }
    args.remove(0);
    let request = match parse_activity_request(&command, &mut args) {
        Ok(request) => request,
        Err(err) => return Ok(usage_failure(ResponseKind::Activity, &err)),
    };
    run_control(request, json, ResponseKind::Activity).await
}

#[derive(Clone, Copy)]
enum ResponseKind {
    Plan,
    Activity,
    Name,
    Archive,
}

impl ResponseKind {
    fn tool(self) -> &'static str {
        match self {
            ResponseKind::Plan => "sulion plan",
            ResponseKind::Activity => "sulion activity",
            ResponseKind::Name => "sulion name",
            ResponseKind::Archive => "sulion archive",
        }
    }

    fn recovery(self) -> &'static str {
        match self {
            ResponseKind::Plan => "sulion plan tree --all",
            ResponseKind::Activity => "sulion activity status",
            ResponseKind::Name => "sulion name show",
            ResponseKind::Archive => "sulion archive status",
        }
    }
}

fn usage_failure(kind: ResponseKind, err: &anyhow::Error) -> i32 {
    let tool = kind.tool();
    eprintln!("{tool}: {err}");
    eprintln!("next: {tool} help");
    64
}

async fn run_control(
    request: ControlRequest,
    json: bool,
    kind: ResponseKind,
) -> anyhow::Result<i32> {
    let tool = kind.tool();
    let response = match call(request).await {
        Ok(response) => response,
        Err(err) => {
            eprintln!("{tool}: {err}");
            eprintln!("next: {tool} help");
            return Ok(65);
        }
    };
    if !response.ok {
        let message = response
            .error
            .unwrap_or_else(|| "control request failed".to_string());
        eprintln!("{tool}: {message}");
        eprintln!("next: {}", kind.recovery());
        return Ok(66);
    }
    let data = response.data.unwrap_or(Value::Null);
    if json {
        println!("{}", serde_json::to_string_pretty(&data)?);
        return Ok(0);
    }
    match kind {
        ResponseKind::Plan => print_plan_data(&data, true),
        ResponseKind::Activity => print_activity_data(&data),
        ResponseKind::Name => name::print_name_data(&data),
        ResponseKind::Archive => archive::print_archive_data(&data),
    }
    Ok(0)
}

fn print_activity_data(data: &Value) {
    if data.is_null() {
        println!("No explicit activity state.");
        return;
    }
    if data["cleared"].as_bool() == Some(true) {
        println!("Activity state cleared.");
        return;
    }
    println!(
        "{}{}{}",
        data["state"].as_str().unwrap_or("unknown"),
        data["summary"]
            .as_str()
            .map(|value| format!(" — {value}"))
            .unwrap_or_default(),
        data["reason"]
            .as_str()
            .map(|value| format!(" ({value})"))
            .unwrap_or_default()
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::activity::ActivityState;
    use crate::plans::{BoundaryAttribution, DispatchAgent, EntryKind, NodeKind, NodeState};

    #[test]
    fn add_parses_kind_parent_state_size_and_role() {
        let parent = Uuid::new_v4();
        let mut args = vec![
            "Build tree API".to_string(),
            "--under".to_string(),
            parent.to_string(),
            "--state".to_string(),
            "ready".to_string(),
            "--size".to_string(),
            "m".to_string(),
            "--role".to_string(),
            "backend".to_string(),
            "--attach".to_string(),
        ];
        let request = parse_plan_request("add", &mut args).unwrap();
        let ControlRequest::PlanCreateNode { input } = request else {
            panic!("expected PlanCreateNode");
        };
        assert_eq!(input.kind, NodeKind::Task);
        assert_eq!(input.title, "Build tree API");
        assert_eq!(input.parent_id, Some(parent));
        assert_eq!(input.state, Some(NodeState::Ready));
        assert_eq!(input.size.as_deref(), Some("m"));
        assert_eq!(input.assigned_role.as_deref(), Some("backend"));
        assert!(input.attach_current_pty);

        let mut cap_args = vec![
            "Rendering".to_string(),
            "--kind".to_string(),
            "capability".to_string(),
            "--state".to_string(),
            "active".to_string(),
        ];
        let cap_req = parse_plan_request("add", &mut cap_args).unwrap();
        let ControlRequest::PlanCreateNode { input } = cap_req else {
            panic!("expected PlanCreateNode");
        };
        assert_eq!(input.kind, NodeKind::Capability);
        assert_eq!(input.title, "Rendering");
        assert_eq!(input.state, Some(NodeState::Active));

        let node = Uuid::new_v4();
        let mut edit_args = vec![
            node.to_string(),
            "--kind".to_string(),
            "capability".to_string(),
            "--state".to_string(),
            "active".to_string(),
        ];
        let edit_req = parse_plan_request("edit", &mut edit_args).unwrap();
        let ControlRequest::PlanEditNode { node_id, input } = edit_req else {
            panic!("expected PlanEditNode");
        };
        assert_eq!(node_id, Some(node));
        assert_eq!(input.kind, Some(NodeKind::Capability));
        assert_eq!(input.state, Some(NodeState::Active));
    }

    #[test]
    fn move_handles_root_and_start_keywords() {
        let node = Uuid::new_v4();
        let mut args = vec![
            node.to_string(),
            "--under".to_string(),
            "root".to_string(),
            "--after".to_string(),
            "start".to_string(),
            "--revision".to_string(),
            "4".to_string(),
        ];
        let request = parse_plan_request("move", &mut args).unwrap();
        let ControlRequest::PlanMoveNode { node_id, input } = request else {
            panic!("expected PlanMoveNode");
        };
        assert_eq!(node_id, node);
        assert!(input.to_root);
        assert_eq!(input.parent_id, None);
        assert!(input.to_start);
        assert_eq!(input.after_sibling_id, None);
        assert_eq!(input.revision, Some(4));
    }

    #[test]
    fn depend_requires_exactly_one_direction() {
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let mut args = vec![a.to_string(), "--on".to_string(), b.to_string()];
        assert_eq!(
            parse_plan_request("depend", &mut args).unwrap(),
            ControlRequest::PlanAddDependency {
                node_id: a,
                depends_on_id: b,
            }
        );

        let mut args = vec![
            a.to_string(),
            "--on".to_string(),
            b.to_string(),
            "--remove".to_string(),
            b.to_string(),
        ];
        assert!(parse_plan_request("depend", &mut args).is_err());
    }

    #[test]
    fn entry_add_and_edit_parse_flags() {
        let mut args = vec![
            "add".to_string(),
            "boundary".to_string(),
            "LAN-only".to_string(),
            "--attribution".to_string(),
            "user_requirement".to_string(),
        ];
        let request = parse_plan_request("entry", &mut args).unwrap();
        let ControlRequest::PlanAddEntry { input, .. } = request else {
            panic!("expected PlanAddEntry");
        };
        assert_eq!(input.kind, EntryKind::Boundary);
        assert_eq!(
            input.attribution,
            Some(BoundaryAttribution::UserRequirement)
        );

        let q = Uuid::new_v4();
        let d = Uuid::new_v4();
        let mut args = vec![
            "edit".to_string(),
            q.to_string(),
            "--answer".to_string(),
            d.to_string(),
        ];
        let request = parse_plan_request("entry", &mut args).unwrap();
        let ControlRequest::PlanEditEntry { entry_id, input } = request else {
            panic!("expected PlanEditEntry");
        };
        assert_eq!(entry_id, q);
        assert_eq!(input.answer_entry_id, Some(d));
    }

    #[test]
    fn dispatch_and_worker_commands_parse() {
        let node = Uuid::new_v4();
        let mut args = vec![
            node.to_string(),
            "--agent".to_string(),
            "codex".to_string(),
            "--role".to_string(),
            "backend".to_string(),
        ];
        let request = parse_plan_request("dispatch", &mut args).unwrap();
        let ControlRequest::PlanDispatch { input } = request else {
            panic!("expected PlanDispatch");
        };
        assert_eq!(input.node_id, node);
        assert_eq!(input.agent, DispatchAgent::Codex);
        assert_eq!(input.role.as_deref(), Some("backend"));

        let pty = Uuid::new_v4();
        let mut args = vec!["status".to_string(), pty.to_string()];
        assert_eq!(
            parse_plan_request("worker", &mut args).unwrap(),
            ControlRequest::PlanWorkerStatus { pty_id: pty }
        );
    }

    #[test]
    fn name_command_parses_set_show_and_clear() {
        use super::name::parse_name_request;

        let mut args = vec![
            "ingest".to_string(),
            "batcher".to_string(),
            "refactor".to_string(),
        ];
        let request = parse_name_request(&mut args).unwrap();
        assert_eq!(
            request,
            ControlRequest::SessionNameSet {
                name: Some("ingest batcher refactor".to_string()),
                focus: false,
            }
        );

        let mut args = vec!["--focus".to_string(), "new purpose".to_string()];
        assert_eq!(
            parse_name_request(&mut args).unwrap(),
            ControlRequest::SessionNameSet {
                name: Some("new purpose".to_string()),
                focus: true,
            }
        );
        assert!(parse_name_request(&mut vec!["--focus".to_string()]).is_err());

        let mut args = vec!["show".to_string()];
        assert_eq!(
            parse_name_request(&mut args).unwrap(),
            ControlRequest::SessionNameGet
        );

        let mut args = vec!["clear".to_string()];
        assert_eq!(
            parse_name_request(&mut args).unwrap(),
            ControlRequest::SessionNameSet {
                name: None,
                focus: false,
            }
        );
    }

    #[test]
    fn activity_waiting_takes_a_positional_reason() {
        let mut args = vec!["Choose the migration policy".to_string()];
        let request = parse_activity_request("waiting", &mut args).unwrap();
        let ControlRequest::ActivitySet { state, reason, .. } = request else {
            panic!("expected ActivitySet");
        };
        assert_eq!(state, ActivityState::NeedsInput);
        assert_eq!(reason.as_deref(), Some("Choose the migration policy"));
    }
}
