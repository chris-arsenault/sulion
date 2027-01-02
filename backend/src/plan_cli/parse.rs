use std::ffi::OsString;

use anyhow::{anyhow, bail};
use uuid::Uuid;

use crate::activity::ActivityState;
use crate::correlate::ControlRequest;
use crate::plans::{
    BoundaryAttribution, CreateEntryInput, CreateNodeInput, DispatchAgent, DispatchNodeInput,
    EditEntryInput, EditNodeInput, EntryKind, IntegrateNodeInput, MoveNodeInput, NodeKind,
    NodeState, PlanPatchInput, RecordEvidenceInput,
};

pub(super) fn parse_activity_request(
    command: &str,
    args: &mut Vec<String>,
) -> anyhow::Result<ControlRequest> {
    let request = match command {
        "working" => {
            let summary = take_option(args, "--summary")?.or_else(|| take_positional(args));
            ControlRequest::ActivitySet {
                state: ActivityState::Working,
                summary,
                reason: None,
            }
        }
        "waiting" | "needs-input" => {
            let summary = take_option(args, "--summary")?;
            let reason = take_option(args, "--reason")?.or_else(|| take_positional(args));
            ControlRequest::ActivitySet {
                state: ActivityState::NeedsInput,
                summary,
                reason,
            }
        }
        "blocked" => {
            let summary = take_option(args, "--summary")?;
            let reason = take_option(args, "--reason")?.or_else(|| take_positional(args));
            ControlRequest::ActivitySet {
                state: ActivityState::Blocked,
                summary,
                reason,
            }
        }
        "awaiting" | "awaiting-prompt" => {
            let summary = take_option(args, "--summary")?.or_else(|| take_positional(args));
            ControlRequest::ActivitySet {
                state: ActivityState::AwaitingPrompt,
                summary,
                reason: None,
            }
        }
        "clear" => ControlRequest::ActivityClear,
        "status" | "show" => ControlRequest::ActivityGet,
        other => bail!("unknown activity command: {other}"),
    };
    reject_unknown_options(args)?;
    Ok(request)
}

pub(crate) fn parse_plan_request(
    command: &str,
    args: &mut Vec<String>,
) -> anyhow::Result<ControlRequest> {
    match command {
        "tree" => {
            let include_closed = take_flag(args, "--all");
            let node_id = optional_node_id(args, "--node")?;
            reject_unknown_options(args)?;
            Ok(ControlRequest::PlanTree {
                node_id,
                include_closed,
            })
        }
        "show" => {
            let node_id = optional_node_id(args, "--node")?;
            reject_unknown_options(args)?;
            Ok(ControlRequest::PlanShow { node_id })
        }
        "current" => {
            reject_unknown_options(args)?;
            Ok(ControlRequest::PlanCurrent)
        }
        "ready" => {
            let root_id = optional_node_id(args, "--root")?;
            reject_unknown_options(args)?;
            Ok(ControlRequest::PlanReady { root_id })
        }
        "questions" => {
            let root_id = optional_node_id(args, "--root")?;
            reject_unknown_options(args)?;
            Ok(ControlRequest::PlanQuestions { root_id })
        }
        "history" => {
            let node_id = optional_node_id(args, "--node")?;
            reject_unknown_options(args)?;
            Ok(ControlRequest::PlanHistory { node_id })
        }
        "add" => parse_add_request(args),
        "edit" => parse_edit_request(args),
        "move" => parse_move_request(args),
        "depend" => parse_depend_request(args),
        "entry" => parse_entry_request(args),
        "basis" => parse_basis_request(args),
        "evidence" => parse_evidence_request(args),
        "patch" => parse_patch_request(args),
        "attach" => {
            let node_id = take_positional(args)
                .ok_or_else(|| anyhow!("node id is required"))
                .and_then(|raw| parse_uuid(&raw, "node id"))?;
            reject_unknown_options(args)?;
            Ok(ControlRequest::PlanAttach { node_id })
        }
        "detach" => {
            let node_id = optional_node_id(args, "--node")?;
            reject_unknown_options(args)?;
            Ok(ControlRequest::PlanDetach { node_id })
        }
        "dispatch" => parse_dispatch_request(args),
        "workers" => {
            let root_id = optional_node_id(args, "--root")?;
            reject_unknown_options(args)?;
            Ok(ControlRequest::PlanWorkers { root_id })
        }
        "worker" => parse_worker_request(args),
        "integrate" => parse_integrate_request(args),
        other => bail!("unknown plan command: {other}"),
    }
}

fn parse_add_request(args: &mut Vec<String>) -> anyhow::Result<ControlRequest> {
    let parent_id = take_uuid_option(args, "--under")?;
    let kind = take_option(args, "--kind")?
        .map(|raw| NodeKind::parse(&raw))
        .transpose()?
        .unwrap_or_default();
    let state = take_option(args, "--state")?
        .map(|raw| NodeState::parse(&raw))
        .transpose()?;
    let body = take_option(args, "--body")?.unwrap_or_default();
    let acceptance = take_option(args, "--acceptance")?.unwrap_or_default();
    let size = take_option(args, "--size")?;
    let assigned_role = take_option(args, "--role")?;
    let attach_current_pty = take_flag(args, "--attach");
    let note = take_option(args, "--note")?;
    let title = take_option(args, "--title")?
        .or_else(|| take_positional(args))
        .ok_or_else(|| anyhow!("node title is required"))?;
    reject_unknown_options(args)?;
    Ok(ControlRequest::PlanCreateNode {
        input: CreateNodeInput {
            repo_name: String::new(),
            parent_id,
            kind,
            title,
            body,
            acceptance,
            size,
            state,
            assigned_role,
            attach_current_pty,
            note,
        },
    })
}

fn parse_edit_request(args: &mut Vec<String>) -> anyhow::Result<ControlRequest> {
    let node_id = take_uuid_option(args, "--node")?;
    let kind = take_option(args, "--kind")?
        .map(|raw| NodeKind::parse(&raw))
        .transpose()?;
    let title = take_option(args, "--title")?;
    let body = take_option(args, "--body")?;
    let acceptance = take_option(args, "--acceptance")?;
    let state = take_option(args, "--state")?
        .map(|raw| NodeState::parse(&raw))
        .transpose()?;
    let blocked_reason = take_option(args, "--blocked-reason")?;
    let size = take_option(args, "--size")?;
    let assigned_role = take_option(args, "--role")?;
    let superseded_by = take_uuid_option(args, "--superseded-by")?;
    let revision = take_option(args, "--revision")?
        .map(|v| {
            v.parse::<i64>()
                .map_err(|_| anyhow!("--revision must be an integer"))
        })
        .transpose()?;
    let note = take_option(args, "--note")?;
    let node_id = match node_id {
        Some(id) => Some(id),
        None => take_positional(args)
            .map(|raw| parse_uuid(&raw, "node id"))
            .transpose()?,
    };
    reject_unknown_options(args)?;
    Ok(ControlRequest::PlanEditNode {
        node_id,
        input: EditNodeInput {
            kind,
            title,
            body,
            acceptance,
            size,
            state,
            blocked_reason,
            assigned_role,
            superseded_by,
            revision,
            note,
        },
    })
}

fn parse_move_request(args: &mut Vec<String>) -> anyhow::Result<ControlRequest> {
    let under = take_option(args, "--under")?;
    let (parent_id, to_root) = match under.as_deref() {
        Some("root") => (None, true),
        Some(raw) => (Some(parse_uuid(raw, "--under")?), false),
        None => (None, false),
    };
    let after = take_option(args, "--after")?;
    let (after_sibling_id, to_start) = match after.as_deref() {
        Some("start") => (None, true),
        Some(raw) => (Some(parse_uuid(raw, "--after")?), false),
        None => (None, false),
    };
    let revision = take_option(args, "--revision")?
        .map(|v| {
            v.parse::<i64>()
                .map_err(|_| anyhow!("--revision must be an integer"))
        })
        .transpose()?;
    let note = take_option(args, "--note")?;
    let node_id = take_positional(args)
        .ok_or_else(|| anyhow!("node id is required"))
        .and_then(|raw| parse_uuid(&raw, "node id"))?;
    reject_unknown_options(args)?;
    Ok(ControlRequest::PlanMoveNode {
        node_id,
        input: MoveNodeInput {
            parent_id,
            to_root,
            after_sibling_id,
            to_start,
            revision,
            note,
        },
    })
}

fn parse_depend_request(args: &mut Vec<String>) -> anyhow::Result<ControlRequest> {
    let on = take_uuid_option(args, "--on")?;
    let remove = take_uuid_option(args, "--remove")?;
    let node_id = take_positional(args)
        .ok_or_else(|| anyhow!("node id is required"))
        .and_then(|raw| parse_uuid(&raw, "node id"))?;
    reject_unknown_options(args)?;
    match (on, remove) {
        (Some(depends_on_id), None) => Ok(ControlRequest::PlanAddDependency {
            node_id,
            depends_on_id,
        }),
        (None, Some(depends_on_id)) => Ok(ControlRequest::PlanRemoveDependency {
            node_id,
            depends_on_id,
        }),
        _ => bail!("depend requires exactly one of --on <other> or --remove <other>"),
    }
}

fn parse_basis_request(args: &mut Vec<String>) -> anyhow::Result<ControlRequest> {
    let clear = take_flag(args, "--clear");
    let node_id = take_positional(args)
        .ok_or_else(|| anyhow!("node id is required"))
        .and_then(|raw| parse_uuid(&raw, "node id"))?;
    let mut entry_ids = Vec::new();
    if clear {
        reject_unknown_options(args)?;
    } else {
        let raw_list =
            take_positional(args).ok_or_else(|| anyhow!("entry IDs (or --clear) are required"))?;
        for part in raw_list.split(',').filter(|s| !s.trim().is_empty()) {
            entry_ids.push(parse_uuid(part.trim(), "entry id")?);
        }
        while let Some(extra) = take_positional(args) {
            for part in extra.split(',').filter(|s| !s.trim().is_empty()) {
                entry_ids.push(parse_uuid(part.trim(), "entry id")?);
            }
        }
        reject_unknown_options(args)?;
    }
    Ok(ControlRequest::PlanSetBasis { node_id, entry_ids })
}

fn parse_evidence_request(args: &mut Vec<String>) -> anyhow::Result<ControlRequest> {
    let explicit_node = take_uuid_option(args, "--node")?;
    let reference = take_option(args, "--ref")?.or(take_option(args, "--reference")?);
    let first = take_positional(args).ok_or_else(|| anyhow!("evidence observation is required"))?;
    let (node_id, observation) = match (explicit_node, take_positional(args)) {
        (Some(id), None) => (Some(id), first),
        (Some(_), Some(extra)) => bail!("unexpected argument: {extra}"),
        (None, Some(obs)) => (Some(parse_uuid(&first, "node id")?), obs),
        (None, None) => (None, first),
    };
    reject_unknown_options(args)?;
    Ok(ControlRequest::PlanRecordEvidence {
        node_id,
        input: RecordEvidenceInput {
            observation,
            reference,
        },
    })
}

fn parse_patch_request(args: &mut Vec<String>) -> anyhow::Result<ControlRequest> {
    let raw = take_positional(args)
        .ok_or_else(|| anyhow!("JSON patch payload (or `-` for stdin) is required"))?;
    reject_unknown_options(args)?;
    let input: PlanPatchInput =
        serde_json::from_str(&raw).map_err(|err| anyhow!("invalid PlanPatchInput JSON: {err}"))?;
    Ok(ControlRequest::PlanPatch { input })
}

fn parse_dispatch_request(args: &mut Vec<String>) -> anyhow::Result<ControlRequest> {
    let agent = take_option(args, "--agent")?
        .ok_or_else(|| anyhow!("--agent <claude|codex|antigravity> is required"))
        .and_then(|raw| DispatchAgent::parse(&raw))?;
    let role = take_option(args, "--role")?;
    let instructions = take_option(args, "--instructions")?;
    let node_id = take_positional(args)
        .ok_or_else(|| anyhow!("node id is required"))
        .and_then(|raw| parse_uuid(&raw, "node id"))?;
    reject_unknown_options(args)?;
    Ok(ControlRequest::PlanDispatch {
        input: DispatchNodeInput {
            node_id,
            agent,
            role,
            instructions,
        },
    })
}

fn parse_worker_request(args: &mut Vec<String>) -> anyhow::Result<ControlRequest> {
    let sub = take_positional(args)
        .ok_or_else(|| anyhow!("worker subcommand (status|interrupt) is required"))?;
    let pty_id = take_positional(args)
        .ok_or_else(|| anyhow!("worker pty-id is required"))
        .and_then(|raw| parse_uuid(&raw, "pty-id"))?;
    reject_unknown_options(args)?;
    match sub.as_str() {
        "status" => Ok(ControlRequest::PlanWorkerStatus { pty_id }),
        "interrupt" => Ok(ControlRequest::PlanWorkerInterrupt { pty_id }),
        other => bail!("unknown worker subcommand: {other}"),
    }
}

fn parse_integrate_request(args: &mut Vec<String>) -> anyhow::Result<ControlRequest> {
    let note = take_option(args, "--note")?;
    let node_id = take_positional(args)
        .ok_or_else(|| anyhow!("node id is required"))
        .and_then(|raw| parse_uuid(&raw, "node id"))?;
    reject_unknown_options(args)?;
    Ok(ControlRequest::PlanIntegrate {
        input: IntegrateNodeInput { node_id, note },
    })
}

fn parse_entry_request(args: &mut Vec<String>) -> anyhow::Result<ControlRequest> {
    let sub = take_positional(args)
        .ok_or_else(|| anyhow!("entry subcommand (add|edit|retire) is required"))?;
    match sub.as_str() {
        "add" => parse_entry_add(args),
        "edit" => parse_entry_edit(args),
        "retire" => {
            let superseded_by = take_uuid_option(args, "--superseded-by")?;
            let entry_id = take_positional(args)
                .ok_or_else(|| anyhow!("entry id is required"))
                .and_then(|raw| parse_uuid(&raw, "entry id"))?;
            reject_unknown_options(args)?;
            Ok(ControlRequest::PlanRetireEntry {
                entry_id,
                superseded_by,
            })
        }
        other => bail!("unknown entry subcommand: {other}"),
    }
}

fn parse_entry_add(args: &mut Vec<String>) -> anyhow::Result<ControlRequest> {
    let node_id = take_uuid_option(args, "--node")?;
    let rationale = take_option(args, "--rationale")?;
    let source = take_option(args, "--source")?;
    let attribution = take_option(args, "--attribution")?
        .map(|raw| BoundaryAttribution::parse(&raw))
        .transpose()?;
    let provisional = take_flag(args, "--provisional").then_some(true);
    let non_blocking = take_flag(args, "--non-blocking");
    let kind = take_positional(args)
        .ok_or_else(|| anyhow!("entry kind is required"))
        .and_then(|raw| EntryKind::parse(&raw))?;
    let text = take_positional(args).ok_or_else(|| anyhow!("entry text is required"))?;
    let blocking = if non_blocking { Some(false) } else { None };
    reject_unknown_options(args)?;
    Ok(ControlRequest::PlanAddEntry {
        node_id,
        input: CreateEntryInput {
            kind,
            text,
            rationale,
            source,
            attribution,
            provisional,
            blocking,
        },
    })
}

fn parse_entry_edit(args: &mut Vec<String>) -> anyhow::Result<ControlRequest> {
    let text = take_option(args, "--text")?;
    let rationale = take_option(args, "--rationale")?;
    let source = take_option(args, "--source")?;
    let attribution = take_option(args, "--attribution")?
        .map(|raw| BoundaryAttribution::parse(&raw))
        .transpose()?;
    let provisional = take_option(args, "--provisional")?
        .map(|raw| parse_bool(&raw, "--provisional"))
        .transpose()?;
    let blocking = take_option(args, "--blocking")?
        .map(|raw| parse_bool(&raw, "--blocking"))
        .transpose()?;
    let answer_entry_id = take_uuid_option(args, "--answer")?;
    let reopen = take_flag(args, "--reopen");
    let entry_id = take_positional(args)
        .ok_or_else(|| anyhow!("entry id is required"))
        .and_then(|raw| parse_uuid(&raw, "entry id"))?;
    reject_unknown_options(args)?;
    Ok(ControlRequest::PlanEditEntry {
        entry_id,
        input: EditEntryInput {
            text,
            rationale,
            source,
            attribution,
            provisional,
            blocking,
            answer_entry_id,
            reopen,
        },
    })
}

fn optional_node_id(args: &mut Vec<String>, flag: &str) -> anyhow::Result<Option<Uuid>> {
    take_uuid_option(args, flag)?.map_or_else(
        || {
            take_positional(args)
                .map(|value| parse_uuid(&value, "node id"))
                .transpose()
        },
        |id| Ok(Some(id)),
    )
}

fn take_uuid_option(args: &mut Vec<String>, name: &str) -> anyhow::Result<Option<Uuid>> {
    take_option(args, name)?
        .map(|value| parse_uuid(&value, name))
        .transpose()
}

pub(super) fn parse_uuid(value: &str, label: &str) -> anyhow::Result<Uuid> {
    Uuid::parse_str(value).map_err(|_| anyhow!("{label} must be a UUID"))
}

fn parse_bool(value: &str, label: &str) -> anyhow::Result<bool> {
    match value.trim() {
        "true" => Ok(true),
        "false" => Ok(false),
        other => bail!("{label} must be true or false (got '{other}')"),
    }
}

pub(super) fn utf8_args(args: &[OsString], command: &str) -> anyhow::Result<Vec<String>> {
    args.iter()
        .map(|arg| {
            arg.to_str()
                .map(str::to_string)
                .ok_or_else(|| anyhow!("{command} arguments must be valid UTF-8"))
        })
        .collect()
}

pub(super) fn take_flag(args: &mut Vec<String>, name: &str) -> bool {
    if let Some(index) = args.iter().position(|arg| arg == name) {
        args.remove(index);
        true
    } else {
        false
    }
}

pub(super) fn take_option(args: &mut Vec<String>, name: &str) -> anyhow::Result<Option<String>> {
    let Some(index) = args.iter().position(|arg| arg == name) else {
        return Ok(None);
    };
    if index + 1 >= args.len() || args[index + 1].starts_with("--") {
        bail!("{name} requires a value");
    }
    args.remove(index);
    Ok(Some(args.remove(index)))
}

fn take_positional(args: &mut Vec<String>) -> Option<String> {
    let index = args.iter().position(|arg| !arg.starts_with('-'))?;
    Some(args.remove(index))
}

pub(super) fn reject_unknown_options(args: &[String]) -> anyhow::Result<()> {
    if let Some(value) = args.first() {
        bail!("unexpected argument: {value}");
    }
    Ok(())
}
