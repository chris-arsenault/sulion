//! `sulion name`: session focus and current task.

use std::ffi::OsString;

use serde_json::Value;

use super::usage::print_name_usage;
use super::{
    reject_unknown_options, run_control, take_flag, usage_failure, utf8_args, ResponseKind,
};
use crate::correlate::ControlRequest;

pub async fn run_name(args: &[OsString]) -> anyhow::Result<i32> {
    let mut args = utf8_args(args, "name")?;
    let json = take_flag(&mut args, "--json");
    if args.is_empty() {
        print_name_usage();
        return Ok(64);
    }
    if matches!(args[0].as_str(), "help" | "-h" | "--help") {
        print_name_usage();
        return Ok(0);
    }
    let request = match parse_name_request(&mut args) {
        Ok(request) => request,
        Err(err) => return Ok(usage_failure(ResponseKind::Name, &err)),
    };
    run_control(request, json, ResponseKind::Name).await
}

pub(super) fn parse_name_request(args: &mut Vec<String>) -> anyhow::Result<ControlRequest> {
    match args[0].as_str() {
        "show" => {
            args.remove(0);
            reject_unknown_options(args)?;
            Ok(ControlRequest::SessionNameGet)
        }
        "clear" => {
            args.remove(0);
            reject_unknown_options(args)?;
            Ok(ControlRequest::SessionNameSet {
                name: None,
                focus: false,
            })
        }
        // Everything else is the name itself; multiple words join so
        // quoting is optional.
        _ => {
            let focus = take_flag(args, "--focus");
            if args.is_empty() {
                anyhow::bail!("--focus needs a name");
            }
            Ok(ControlRequest::SessionNameSet {
                name: Some(args.join(" ")),
                focus,
            })
        }
    }
}

pub(super) fn print_name_data(data: &Value) {
    match data.get("agent_label").and_then(Value::as_str) {
        Some(focus) => println!("Focus: {focus}"),
        None => println!("No agent name set."),
    }
    if let Some(task) = data.get("agent_task").and_then(Value::as_str) {
        println!("Task: {task}");
        println!("If the session's purpose changed: sulion name --focus \"<new purpose>\"");
    }
}
