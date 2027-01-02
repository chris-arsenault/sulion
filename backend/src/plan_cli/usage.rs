//! Reference text for the agent-facing CLIs.

pub(super) fn help_topic(args: &[String]) -> Option<&[String]> {
    let is_help = |arg: &str| matches!(arg, "-h" | "--help");
    if args
        .first()
        .is_some_and(|arg| arg == "help" || is_help(arg))
    {
        return Some(&args[1..]);
    }
    let topic = command_topic(args);
    args.get(topic.len())
        .filter(|arg| is_help(arg))
        .map(|_| topic)
}

pub(super) fn command_topic(args: &[String]) -> &[String] {
    let depth = match args {
        [group, command, ..]
            if matches!(group.as_str(), "entry" | "diagram" | "worker")
                && !command.starts_with('-') =>
        {
            2
        }
        _ => 1,
    };
    &args[..depth.min(args.len())]
}

struct PlanHelpTopic {
    cmd: &'static str,
    sub: &'static str,
    usage: &'static str,
    example: &'static str,
    detail: &'static str,
}

const PLAN_HELP_TOPICS: &[PlanHelpTopic] = &[
    PlanHelpTopic {
        cmd: "tree",
        sub: "",
        usage: "tree [node] [--all]",
        example: "tree --all",
        detail: "Show the plan hierarchy for the repo or a subtree. Open capabilities stay visible while closed roots, canceled nodes, and completed tasks directly under a capability are hidden unless --all is passed.",
    },
    PlanHelpTopic {
        cmd: "show",
        sub: "",
        usage: "show [node]",
        example: "show #1",
        detail: "Show full detail for a node (or the currently attached node), including inherited ancestors, entries, basis staleness, dependencies, evidence, diagrams, children, attachments, and worktree.",
    },
    PlanHelpTopic {
        cmd: "current",
        sub: "",
        usage: "current",
        example: "current",
        detail: "Show the plan node currently attached to this terminal.",
    },
    PlanHelpTopic {
        cmd: "ready",
        sub: "",
        usage: "ready [root]",
        example: "ready",
        detail: "List dispatchable leaf task nodes: kind=task, state=ready, unclaimed, all dependencies done, and no open blocking questions on self or ancestors.",
    },
    PlanHelpTopic {
        cmd: "questions",
        sub: "",
        usage: "questions [root]",
        example: "questions",
        detail: "List unanswered question entries across the repo or subtree, blocking questions first.",
    },
    PlanHelpTopic {
        cmd: "history",
        sub: "",
        usage: "history [node]",
        example: "history",
        detail: "Show audit events for a node (or the currently attached node).",
    },
    PlanHelpTopic {
        cmd: "add",
        sub: "",
        usage: "add <title> [--kind capability|task] [--under <node>] [--state draft|active|ready] [--body <text>] [--acceptance <text>] [--size s|m|l] [--role <role>] [--attach]",
        example: r#"add "Implement tree API" --under #1 --state ready --size m --role backend"#,
        detail: "Create a root node (omit --under) or child node under an existing parent. Defaults to --kind task (states: draft|ready|in_progress|blocked|done|canceled); use --kind capability for living product areas (states: draft|active|canceled). Pass --attach to focus this terminal on the new node.",
    },
    PlanHelpTopic {
        cmd: "edit",
        sub: "",
        usage: "edit [node] [--kind capability|task] [--title <text>] [--body <text>] [--acceptance <text>] [--state draft|active|ready|in_progress|blocked|done|canceled] [--blocked-reason <text>] [--size s|m|l] [--role <role>] [--superseded-by <node>] [--revision <n>] [--note <text>]",
        example: r#"edit --state done --note "All tests passing""#,
        detail: "Edit a node (defaults to the attached node). Pass --kind to convert between capability and task (within hierarchy and worker-claim rules). Pass empty string to clear size, blocked-reason, or role. Pass --revision for optimistic concurrency.",
    },
    PlanHelpTopic {
        cmd: "move",
        sub: "",
        usage: "move <node> [--under <parent|root>] [--after <sibling|start>] [--revision <n>] [--note <text>]",
        example: "move abcdef --under #2 --after start",
        detail: "Reparent and/or reorder a node. Cycle checks reject moving a node under its own descendant.",
    },
    PlanHelpTopic {
        cmd: "depend",
        sub: "",
        usage: "depend <node> --on <other> | --remove <other>",
        example: "depend abcdef --on 123456",
        detail: "Add or remove a cross-tree dependency (node depends on other). Cycle checks keep the dependency graph acyclic.",
    },
    PlanHelpTopic {
        cmd: "entry",
        sub: "add",
        usage: "entry add <kind> <text> [--node <node>] [--rationale <text>] [--source <text>] [--attribution user_requirement|user_correction|agent_proposal] [--provisional] [--non-blocking]",
        example: r#"entry add boundary "LAN-only unless explicitly asked" --attribution user_requirement"#,
        detail: "Add a typed entry to a node (defaults to attached node). Boundaries require --attribution. Decisions accept --provisional. Questions default to blocking; pass --non-blocking for informational questions.",
    },
    PlanHelpTopic {
        cmd: "entry",
        sub: "edit",
        usage: "entry edit <entry-id> [--text <text>] [--rationale <text>] [--source <text>] [--attribution <attr>] [--provisional true|false] [--blocking true|false] [--answer <decision-id> | --reopen]",
        example: "entry edit <question-uuid> --answer <decision-uuid>",
        detail: "Edit a non-retired entry. Substantive edits bump the entry revision so dependent node basis rows are flagged stale. Answering a question requires a non-retired, non-provisional decision in the same repo.",
    },
    PlanHelpTopic {
        cmd: "entry",
        sub: "retire",
        usage: "entry retire <entry-id> [--superseded-by <entry-id>]",
        example: "entry retire <entry-uuid> --superseded-by <new-entry-uuid>",
        detail: "Retire an entry. Nodes citing it in their basis are automatically flagged needs_review.",
    },
    PlanHelpTopic {
        cmd: "basis",
        sub: "",
        usage: "basis <node> <entry-id>[,<entry-id>...] | basis <node> --clear",
        example: "basis abcdef <entry-uuid-1>,<entry-uuid-2>",
        detail: "Record the exact entry IDs (at their current revisions) that a node depends on, or --clear to empty its basis.",
    },
    PlanHelpTopic {
        cmd: "evidence",
        sub: "",
        usage: "evidence [node] <observation> [--ref <text>]",
        example: r#"evidence "Integration suite passed (42/42)" --ref "commit abc123""#,
        detail: "Record an observation against the node's current revision and ancestor revision snapshot.",
    },
    PlanHelpTopic {
        cmd: "patch",
        sub: "",
        usage: "patch - | patch --schema",
        example: "sulion plan patch - < patch.json",
        detail: "Apply a JSON PlanPatchInput atomically in a single transaction. Use --schema to print the JSON Schema.",
    },
    PlanHelpTopic {
        cmd: "attach",
        sub: "",
        usage: "attach <node>",
        example: "attach #1",
        detail: "Attach this terminal to a node for interactive focus (non-claiming; never steals a worker's claimed attachment).",
    },
    PlanHelpTopic {
        cmd: "detach",
        sub: "",
        usage: "detach [node]",
        example: "detach",
        detail: "Detach this terminal from its currently attached node.",
    },
    PlanHelpTopic {
        cmd: "diagram",
        sub: "",
        usage: "diagram <list|register|attach|detach>",
        example: "diagram list",
        detail: "Register saved Arconis workspaces in the repo and attach them (or specific canvas objects) to plan nodes.",
    },
    PlanHelpTopic {
        cmd: "diagram",
        sub: "list",
        usage: "diagram list",
        example: "diagram list",
        detail: "Show registered Arconis diagram titles and room links for this repo.",
    },
    PlanHelpTopic {
        cmd: "diagram",
        sub: "register",
        usage: "diagram register <saved-workspace.json|->",
        example: "diagram register saved-workspace.json",
        detail: "Register an Arconis save_workspace or open_workspace JSON result in this repo.",
    },
    PlanHelpTopic {
        cmd: "diagram",
        sub: "attach",
        usage: "diagram attach <title-or-room-url> [--node <node>] [--object <object-id-or-url>]",
        example: r#"diagram attach "Architecture" --node abcdef --object api_box"#,
        detail: "Attach a registered diagram (or a specific canvas object) to a node (defaults to attached node).",
    },
    PlanHelpTopic {
        cmd: "diagram",
        sub: "detach",
        usage: "diagram detach <title-or-room-url> [--node <node>] [--object <object-id-or-url>]",
        example: r#"diagram detach "Architecture" --node abcdef"#,
        detail: "Detach a diagram (or one specific object link) from a node. It stays registered in the repo.",
    },
    PlanHelpTopic {
        cmd: "dispatch",
        sub: "",
        usage: "dispatch <node> --agent <claude|codex|antigravity> [--role <role>] [--instructions <text>]",
        example: r#"dispatch abcdef --agent codex --role backend"#,
        detail: "Launch an isolated worktree worker session claimed against a dispatchable leaf node.",
    },
    PlanHelpTopic {
        cmd: "workers",
        sub: "",
        usage: "workers [root]",
        example: "workers",
        detail: "List worker sessions claimed against nodes in this repo or subtree.",
    },
    PlanHelpTopic {
        cmd: "worker",
        sub: "status",
        usage: "worker status <pty-id>",
        example: "worker status <pty-uuid>",
        detail: "Inspect a worker session's state, activity, recent operations, and latest turn.",
    },
    PlanHelpTopic {
        cmd: "worker",
        sub: "interrupt",
        usage: "worker interrupt <pty-id>",
        example: "worker interrupt <pty-uuid>",
        detail: "Send Ctrl-C to a live worker session.",
    },
    PlanHelpTopic {
        cmd: "integrate",
        sub: "",
        usage: "integrate <node> [--note <text>]",
        example: r#"integrate abcdef --note "Reviewed and verified""#,
        detail: "Merge a completed worker's worktree branch into its target branch, clean up the worktree, and mark the node done.",
    },
];

fn lookup_plan_help(first: &str, second: &str, len: usize) -> Option<&'static PlanHelpTopic> {
    match len {
        1 => PLAN_HELP_TOPICS
            .iter()
            .find(|topic| topic.cmd == first && topic.sub.is_empty()),
        2 if !second.is_empty() => PLAN_HELP_TOPICS
            .iter()
            .find(|topic| topic.cmd == first && topic.sub == second),
        _ => None,
    }
}

pub(super) fn print_plan_help(topic: &[String]) -> anyhow::Result<()> {
    let first = topic.first().map(String::as_str).unwrap_or_default();
    let second = topic.get(1).map(String::as_str).unwrap_or_default();
    match (first, second, topic.len()) {
        ("", "", 0) => {
            println!(
                "Sulion Plan Tree for the current repository\n\n\
Usage: sulion plan [--tenant NAME | --all-tenants] [--json] <command> ...\n\n\
  Read:      tree, show, current, ready, questions, history\n\
  Author:    add, edit, move, depend, entry, basis, evidence, patch\n\
  Context:   attach, detach\n\
  Design:    diagram (Arconis), sulion dataset (repository-owned tables)\n\
  Dispatch:  dispatch, workers, worker, integrate\n\n\
Node arguments accept a UUID, unique >=6-char UUID prefix, #N root index, or exact title.\n\
Use `sulion plan help <command>` for syntax and an example."
            );
            return Ok(());
        }
        ("entry", "", 1) => {
            println!(
                "Usage: sulion plan entry <add|edit|retire> ...\n\n\
Kinds: requirement, boundary, decision, question, assumption\n\
Use `sulion plan help entry add` or `sulion plan help entry edit` for details."
            );
            return Ok(());
        }
        ("worker", "", 1) => {
            println!("Usage: sulion plan worker <status|interrupt> <pty-id>");
            return Ok(());
        }
        _ => {}
    }

    let entry = lookup_plan_help(first, second, topic.len())
        .ok_or_else(|| anyhow::anyhow!("unknown help topic: {}", topic.join(" ")))?;
    let example = format!("sulion plan {}", entry.example);
    println!(
        "Usage: sulion plan {}\n\n{}\n\n  {example}",
        entry.usage, entry.detail
    );
    Ok(())
}

pub(super) fn print_name_usage() {
    println!(
        "\
Sulion terminal name — what this session is for, and what it is doing now

Usage:
  sulion name [--json] [--focus] <text> | show | clear

Commands:
  <text>          first in a conversation: set the session focus
                  after that: set the current task shown beneath the focus
  --focus <text>  replace the focus and drop the task
  show            print the focus and task
  clear           remove both

Rules:
  complements the user's label; never overwrites it
  keep it short (max 100 chars); name the work, not the model or session ID
  set the focus once the purpose is clear, before substantial work — no
    permission needed, even when the user supplied a label
  name the outcome the session is for, not its first step
  update the task freely; repeating the focus text clears the task
  use --focus only when the session's purpose changes
  a new conversation in the same terminal starts with neither
  navigation uses the user's label, then the focus, then the session ID

Start:
  sulion name \"ingest batcher refactor\"
  sulion name \"run integration tests\""
    );
}

pub(super) fn print_archive_usage() {
    println!(
        "\
Sulion transcript archive — export idle sessions to object storage, purge
them down to their turn digest, restore them on request

Usage:
  sulion archive [--json] <command> ...

Commands:
  help
  status                       store, whether purging is enabled, last cycle and dump,
                               counts, recent requests
  run [--dry-run]              queue a cycle now (dry run only reports what is eligible)
  verify [--deep]              check every archived object against its session row;
                               --deep downloads and re-hashes each one
  restore --session <uuid>     bring one purged session back in full
  restore --month YYYY-MM      every purged session whose archive month matches
  restore --repo <name>        every purged session attributed to a repo
  restore --all                whole history, oldest month first
          [--purge-after]      purge again once the replay is verified
                               (always on for --all)
  list [--limit n]             recent requests and their results

Rules:
  requests are queued here and executed by the control process's archive
    loop; watch progress in the Jobs panel or with `list`
  a purged session keeps its turn digest: prompt, assistant text, tool
    headers, files touched, tokens. Search, `sulion-retrieve turn`, and
    file-history keep working on it; tool output and per-operation detail
    need a restore
  a restore replays the archived lines through the normal ingest path; the
    session then looks exactly as it did before the purge

Purging:
  off until the deployment sets SULION_ARCHIVE_PURGE_ENABLED to 1 in
    compose.yaml, which is a reviewed commit, not a command; until then a
    cycle exports and dumps and deletes nothing
  sulion archive verify --deep  re-reads every object from the store; run it
                                before that commit

Start:
  sulion archive status
  sulion archive restore --session <agent-session-uuid>"
    );
}

pub(super) fn print_activity_usage() {
    println!(
        "\
Sulion terminal activity — what this terminal is doing right now

Usage:
  sulion activity [--json] <command>

Commands:
  help
  working [summary]
  waiting [reason]      (alias: needs-input)
  blocked [reason]
  awaiting [summary]    (alias: awaiting-prompt)
  status
  clear

Rules:
  routine working/idle transitions are reported automatically by the agent
    lifecycle; publish explicit states only when they say more
  use waiting only when a user decision or permission is actually required
  an explicit waiting/blocked state persists until an explicit working or
    clear releases it

Start:
  sulion activity status
  sulion activity waiting --reason \"Choose the migration policy\""
    );
}
