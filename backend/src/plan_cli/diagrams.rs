use anyhow::{anyhow, ensure, Context};
use serde_json::Value;

use super::{
    call_data, reject_unknown_options, reminder, resolve_node_ref, take_option, CliError,
    ControlRequest,
};
use crate::plans::diagrams::Diagram;

fn registration(path: &str) -> anyhow::Result<Diagram> {
    let bytes = if path == "-" {
        std::io::read_to_string(std::io::stdin().lock())?
    } else {
        std::fs::read_to_string(path)?
    };
    let result: Value = serde_json::from_str(&bytes)?;
    let result = result.get("result").unwrap_or(&result);
    serde_json::from_value(result.get("structuredContent").unwrap_or(result).clone())
        .context("expected an Arconis saved workspace with a title, workspace_id and room_id")
}

fn select(diagrams: &[Diagram], name: &str) -> anyhow::Result<Diagram> {
    let mut matches = diagrams
        .iter()
        .filter(|d| d.title == name || d.url() == name);
    let diagram = matches
        .next()
        .context("diagram not found; use sulion plan diagram list")?;
    ensure!(
        matches.next().is_none(),
        "multiple diagrams have that title; use its room URL"
    );
    Ok(diagram.clone())
}

fn extract_object_id(raw: &str, diagram: &Diagram) -> String {
    let trimmed = raw.trim();
    if let Some(id) = trimmed.strip_prefix(&format!("{}&item=", diagram.url())) {
        id.to_owned()
    } else {
        trimmed.to_owned()
    }
}

pub(super) async fn run(mut args: Vec<String>, json: bool) -> Result<i32, CliError> {
    match args.as_slice() {
        [action] if action == "list" => {
            let result = call_data(ControlRequest::PlanDiagramList).await?;
            reminder::print_attached(json).await;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&result)
                        .map_err(|e| CliError::Service(e.into()))?
                );
            } else {
                let diagrams: Vec<Diagram> = serde_json::from_value(result["diagrams"].clone())
                    .map_err(|e| CliError::Service(e.into()))?;
                if diagrams.is_empty() {
                    println!("No diagrams registered.");
                } else {
                    for diagram in diagrams {
                        println!("{}  {}", diagram.title, diagram.url());
                    }
                }
            }
            return Ok(0);
        }
        [action, path] if action == "register" => {
            let diagram = registration(path).map_err(CliError::Usage)?;
            let result = call_data(ControlRequest::PlanDiagramRegister { diagram }).await?;
            reminder::print_attached(json).await;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&result)
                        .map_err(|e| CliError::Service(e.into()))?
                );
            } else {
                let diagram: Diagram = serde_json::from_value(result["diagram"].clone())
                    .map_err(|e| CliError::Service(e.into()))?;
                println!("Registered {}  {}", diagram.title, diagram.url());
            }
            return Ok(0);
        }
        [action, ..] if action == "attach" || action == "detach" => {}
        _ => {
            return Err(CliError::Usage(anyhow!(
                "expected diagram list, register, attach or detach; see sulion plan help diagram"
            )));
        }
    }

    let attach = args.remove(0) == "attach";
    let node_id = match take_option(&mut args, "--node").map_err(CliError::Usage)? {
        Some(raw) => Some(resolve_node_ref(&raw).await?),
        None => None,
    };
    let object_arg = take_option(&mut args, "--object").map_err(CliError::Usage)?;
    let (name, remaining) = args
        .split_first()
        .context("diagram title or room URL required")
        .map_err(CliError::Usage)?;
    reject_unknown_options(remaining).map_err(CliError::Usage)?;

    let registry = call_data(ControlRequest::PlanDiagramList).await?;
    let diagrams: Vec<Diagram> = serde_json::from_value(registry["diagrams"].clone())
        .map_err(|e| CliError::Service(e.into()))?;
    let diagram = select(&diagrams, name).map_err(CliError::Service)?;

    let request = if attach {
        let object_id = object_arg
            .as_deref()
            .map(|raw| extract_object_id(raw, &diagram))
            .unwrap_or_default();
        ControlRequest::PlanDiagramAttach {
            node_id,
            workspace_id: diagram.workspace_id,
            object_id,
        }
    } else {
        let object_id = object_arg
            .as_deref()
            .map(|raw| extract_object_id(raw, &diagram));
        ControlRequest::PlanDiagramDetach {
            node_id,
            workspace_id: diagram.workspace_id,
            object_id,
        }
    };
    reminder::run(request, json, false)
        .await
        .map_err(CliError::Service)
}
