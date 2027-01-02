use std::path::{Path, PathBuf};

use uuid::Uuid;

use crate::agent::AgentType;
use crate::worktree::WorkspaceManager;

use super::{launcher_command, SessionCreateRequest, SessionLaunch};

pub(super) fn plan_node_id(request: &SessionCreateRequest) -> Option<Uuid> {
    request.plan_node_id.or(match &request.launch {
        SessionLaunch::PlanWorker { node_id, .. } => Some(*node_id),
        _ => None,
    })
}

pub(super) fn worker_claim(
    launch: &SessionLaunch,
    workspace_id: Uuid,
) -> Option<crate::pty::PlanWorkerClaim> {
    match launch {
        SessionLaunch::PlanWorker { node_id, role, .. } => Some(crate::pty::PlanWorkerClaim {
            node_id: *node_id,
            workspace_id,
            role: (!role.trim().is_empty()).then(|| role.trim().to_string()),
        }),
        _ => None,
    }
}

pub(super) async fn cleanup_failed_plan_worktree(
    workspace_state: &WorkspaceManager,
    workspace_id: Uuid,
) {
    if let Err(cleanup_err) = workspace_state
        .delete_workspace(
            workspace_id,
            crate::worktree::DeleteWorkspaceOptions {
                force: true,
                delete_branch: true,
            },
        )
        .await
    {
        tracing::warn!(
            %workspace_id,
            %cleanup_err,
            "failed to clean up newly created plan worktree after spawn failure"
        );
    }
}

pub(super) fn resolve_plan_worker_launch(
    #[allow(unused_variables)] repos_root: &Path,
    id: Uuid,
    agent: crate::plans::DispatchAgent,
    role: &str,
    instructions: &str,
    assignment: &str,
) -> (PathBuf, Vec<String>, Option<String>) {
    let (agent_type, command) = plan_worker_command(id, agent, role, instructions, assignment);
    #[cfg(feature = "integration-tests")]
    let command = {
        let dir = super::shell_quote(repos_root);
        let cmd = command.replacen(
            &super::shell_quote(&crate::agent::binary_path()),
            &format!("{dir}/sulion"),
            1,
        );
        format!("export SULION_REAL_CLAUDE={dir}/fixture SULION_REAL_CODEX={dir}/fixture SULION_REAL_AGY={dir}/fixture SULION_CODEX_SESSIONS={dir}/sessions SULION_CORRELATE_SOCK={dir}/fixture.sock SULION_RETRIEVAL_URL=http://127.0.0.1:1\n{cmd} 2>{dir}/{id}.err")
    };
    (
        "/bin/bash".into(),
        vec!["-c".into(), command],
        Some(agent_type.as_str().into()),
    )
}

pub(super) fn is_headless(launch: &SessionLaunch) -> bool {
    matches!(launch, SessionLaunch::PlanWorker { .. })
}

pub(super) fn dispatch_prompt(launch: &SessionLaunch) -> Option<String> {
    match launch {
        SessionLaunch::PlanWorker {
            role,
            instructions,
            assignment,
            ..
        } => Some(build_worker_prompt(role, instructions, assignment).1),
        _ => None,
    }
}

fn build_worker_prompt(role: &str, instructions: &str, assignment: &str) -> (String, String) {
    let role_prefix = if role.trim().is_empty() {
        String::new()
    } else {
        format!("Role: {}\n", role.trim())
    };
    let full_instructions = format!("{role_prefix}{instructions}").trim().to_string();
    let prompt = if full_instructions.is_empty() {
        assignment.to_string()
    } else {
        format!("{full_instructions}\n\nAssignment:\n{assignment}")
    };
    (full_instructions, prompt)
}

pub(super) fn plan_worker_command(
    id: Uuid,
    agent: crate::plans::DispatchAgent,
    role: &str,
    instructions: &str,
    assignment: &str,
) -> (AgentType, String) {
    use crate::plans::DispatchAgent;
    let (full_instructions, prompt) = build_worker_prompt(role, instructions, assignment);
    let session = id.to_string();
    let print_prompt = format!("--print={prompt}");
    let (agent_type, args): (AgentType, Vec<&str>) = match agent {
        DispatchAgent::Claude => (
            AgentType::Claude,
            vec![
                "--print",
                "--dangerously-skip-permissions",
                "--session-id",
                &session,
                "--append-system-prompt",
                &full_instructions,
                "--",
                assignment,
            ],
        ),
        DispatchAgent::Codex => (AgentType::Codex, vec!["--yolo", "exec", "--", &prompt]),
        DispatchAgent::Antigravity => (AgentType::Antigravity, vec![&print_prompt]),
    };
    (
        agent_type,
        format!("exec {} </dev/null", launcher_command(agent_type, &args)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_worker_command_builds_non_interactive_args_for_all_three_harnesses() {
        let id = Uuid::new_v4();
        let (agent, cmd) = plan_worker_command(
            id,
            crate::plans::DispatchAgent::Claude,
            "implementer",
            "Follow rules",
            "Do the task",
        );
        assert_eq!(agent, AgentType::Claude);
        assert!(cmd.contains("'--print'"));
        assert!(cmd.contains("'--dangerously-skip-permissions'"));
        assert!(cmd.contains(&format!("'--session-id' '{id}'")));
        assert!(cmd.contains("'--append-system-prompt'"));
        assert!(cmd.contains("'Do the task'"));

        let (agent, cmd) = plan_worker_command(
            id,
            crate::plans::DispatchAgent::Codex,
            "implementer",
            "Follow rules",
            "Do the task",
        );
        assert_eq!(agent, AgentType::Codex);
        assert!(cmd.contains("'--yolo' 'exec' '--'"));
        assert!(cmd.contains("Role: implementer"));

        let (agent, cmd) = plan_worker_command(
            id,
            crate::plans::DispatchAgent::Antigravity,
            "",
            "Follow rules",
            "Do the task",
        );
        assert_eq!(agent, AgentType::Antigravity);
        assert!(cmd.contains("'--print=Follow rules\n\nAssignment:\nDo the task'"));
        assert!(!cmd.contains(" '--' '"));
        assert!(!cmd.contains("skip-permissions"));
    }
}
