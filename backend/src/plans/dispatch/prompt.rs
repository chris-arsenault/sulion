use crate::plans::model::{EntryKind, NodeState, PlanEntryView, PlanNodeView};

pub(super) fn ensure_dispatchable(node: &PlanNodeView) -> anyhow::Result<()> {
    if node.dispatchable {
        return Ok(());
    }
    if !node.is_leaf {
        anyhow::bail!(
            "cannot dispatch node {}: only leaf nodes can be dispatched (this node has active children)",
            node.id
        );
    }
    if node.state != NodeState::Ready {
        anyhow::bail!(
            "cannot dispatch node {}: node must be in 'ready' state (currently '{}')",
            node.id,
            node.state
        );
    }
    if let Some(canceled) = node
        .ancestors
        .iter()
        .find(|a| a.state == NodeState::Canceled)
    {
        anyhow::bail!(
            "cannot dispatch node {}: node sits under canceled ancestor '{}' ({})",
            node.id,
            canceled.title,
            canceled.id
        );
    }
    if let Some(claim) = node
        .attachments
        .iter()
        .find(|a| a.claimed && a.detached_at.is_none())
    {
        anyhow::bail!(
            "cannot dispatch node {}: already claimed by active worker PTY {}",
            node.id,
            claim.pty_session_id
        );
    }
    if let Some(dep) = node
        .dependencies
        .iter()
        .find(|d| d.state != NodeState::Done)
    {
        anyhow::bail!(
            "cannot dispatch node {}: waiting on unfinished dependency '{}' ({}, state={})",
            node.id,
            dep.title,
            dep.node_id,
            dep.state
        );
    }
    for anc in &node.ancestors {
        if let Some(q) = anc.entries.iter().find(|e| is_open_blocking_question(e)) {
            anyhow::bail!(
                "cannot dispatch node {}: blocked by open question {} on ancestor '{}': {}",
                node.id,
                q.id,
                anc.title,
                q.text
            );
        }
    }
    if let Some(q) = node.entries.iter().find(|e| is_open_blocking_question(e)) {
        anyhow::bail!(
            "cannot dispatch node {}: blocked by open question {}: {}",
            node.id,
            q.id,
            q.text
        );
    }
    anyhow::bail!("cannot dispatch node {}: node is not dispatchable", node.id)
}

fn is_open_blocking_question(entry: &PlanEntryView) -> bool {
    entry.kind == EntryKind::Question
        && entry.blocking
        && entry.retired_at.is_none()
        && entry.answer_entry_id.is_none()
}

pub(super) fn build_worker_instructions(node: &PlanNodeView, extra: Option<&str>) -> String {
    let mut parts = vec![format!(
        "You are an autonomous Sulion worker executing plan node {} in repository '{}'.\n\
         Work strictly inside your isolated git worktree branch.\n\
         Commit all changes cleanly on your isolated worktree branch before exiting.\n\
         Do NOT merge into main or switch branches yourself; leave a clean `git status` for integration via `sulion plan integrate {}`.",
        node.id, node.repo_name, node.id
    )];
    if let Some(extra) = extra.map(str::trim).filter(|s| !s.is_empty()) {
        parts.push(extra.to_string());
    }
    parts.join("\n\n")
}

pub(super) fn build_worker_assignment(node: &PlanNodeView) -> String {
    let mut out = String::new();
    out.push_str(&format!("# Plan Task: {}\n\n", node.title));
    out.push_str(&format!("- **Node ID:** `{}`\n", node.id));
    out.push_str(&format!("- **Repository:** `{}`\n", node.repo_name));
    if let Some(size) = node.size.as_deref() {
        out.push_str(&format!("- **Size:** `{size}`\n"));
    }
    if let Some(role) = node.assigned_role.as_deref() {
        out.push_str(&format!("- **Assigned Role:** `{role}`\n"));
    }

    append_ancestors_and_inherited(&mut out, node);

    if !node.body.trim().is_empty() {
        out.push_str("\n## Description\n");
        out.push_str(node.body.trim());
        out.push('\n');
    }

    if !node.acceptance.trim().is_empty() {
        out.push_str("\n## Acceptance Criteria\n");
        out.push_str(node.acceptance.trim());
        out.push('\n');
    }

    append_own_entries(&mut out, node);
    append_basis_deps_evidence(&mut out, node);

    out.push_str("\n## Reporting & Completion Protocol\n");
    out.push_str(&format!(
        "1. Record verification results and key findings with:\n   \
         `sulion plan evidence {} \"<observation>\" --ref \"<test/commit/file>\"`\n",
        node.id
    ));
    out.push_str(&format!(
        "2. Commit all your changes cleanly on your isolated git worktree branch. \
         Do **NOT** merge into `main` or switch branches yourself; leave a clean `git status` for integration.\n\
         3. When done (or blocked), update the node state before exiting:\n   \
         - Completed: `sulion plan edit {} --state done --note \"<concise summary>\"`\n   \
         - Blocked: `sulion plan edit {} --state blocked --blocked-reason \"<clear blocker>\"`\n",
        node.id, node.id
    ));
    out
}

fn entry_meta(entry: &PlanEntryView) -> String {
    let mut meta = vec![entry.kind.as_str().to_string()];
    if let Some(attr) = entry.attribution {
        meta.push(attr.as_str().to_string());
    }
    if entry.provisional {
        meta.push("provisional".to_string());
    }
    meta.join(", ")
}

fn append_ancestors_and_inherited(out: &mut String, node: &PlanNodeView) {
    if node.ancestors.is_empty() {
        return;
    }
    out.push_str("\n## Plan Hierarchy (Root → Parent)\n");
    for anc in &node.ancestors {
        out.push_str(&format!("- {} (`{}` — {})\n", anc.title, anc.id, anc.state));
    }

    let mut inherited_lines = Vec::new();
    for anc in &node.ancestors {
        for entry in anc.entries.iter().filter(|e| e.retired_at.is_none()) {
            let mut line = format!(
                "- [{} | from \"{}\"] {}",
                entry_meta(entry),
                anc.title,
                entry.text
            );
            if let Some(rationale) = entry.rationale.as_deref().filter(|r| !r.trim().is_empty()) {
                line.push_str(&format!(" _(Rationale: {rationale})_"));
            }
            inherited_lines.push(line);
        }
    }
    if !inherited_lines.is_empty() {
        out.push_str("\n## Inherited Boundaries, Decisions & Guidance\n");
        for line in inherited_lines {
            out.push_str(&line);
            out.push('\n');
        }
    }
}

fn append_own_entries(out: &mut String, node: &PlanNodeView) {
    let own_entries: Vec<_> = node
        .entries
        .iter()
        .filter(|e| e.retired_at.is_none())
        .collect();
    if own_entries.is_empty() {
        return;
    }
    out.push_str("\n## Node Guidance & Entries\n");
    for entry in own_entries {
        out.push_str(&format!("- [{}] {}", entry_meta(entry), entry.text));
        if let Some(rationale) = entry.rationale.as_deref().filter(|r| !r.trim().is_empty()) {
            out.push_str(&format!(" _(Rationale: {rationale})_"));
        }
        out.push('\n');
    }
}

fn append_basis_deps_evidence(out: &mut String, node: &PlanNodeView) {
    if !node.basis.is_empty() {
        out.push_str("\n## Basis Entries\n");
        for b in &node.basis {
            let status = if b.retired {
                " [RETIRED]"
            } else if b.stale {
                " [STALE]"
            } else {
                ""
            };
            out.push_str(&format!(
                "- [{} `{}`{}] {}\n",
                b.kind, b.entry_id, status, b.text
            ));
        }
    }

    if !node.dependencies.is_empty() {
        out.push_str("\n## Dependencies\n");
        for dep in &node.dependencies {
            out.push_str(&format!(
                "- {} (`{}` — {})\n",
                dep.title, dep.node_id, dep.state
            ));
        }
    }

    if !node.evidence.is_empty() {
        out.push_str("\n## Existing Evidence\n");
        for ev in &node.evidence {
            match ev.reference.as_deref().filter(|r| !r.trim().is_empty()) {
                Some(r) => out.push_str(&format!("- {} (ref: `{r}`)\n", ev.observation)),
                None => out.push_str(&format!("- {}\n", ev.observation)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use chrono::Utc;
    use uuid::Uuid;

    use super::*;
    use crate::plans::model::{
        BoundaryAttribution, PlanAncestor, PlanBasisView, PlanDependencyView,
    };

    fn sample_node(dispatchable: bool) -> PlanNodeView {
        let now = Utc::now();
        let root_id = Uuid::new_v4();
        let node_id = Uuid::new_v4();
        let boundary_id = Uuid::new_v4();
        PlanNodeView {
            id: node_id,
            repo_name: "sulion".to_string(),
            parent_id: Some(root_id),
            root_id,
            depth: 1,
            position: 1,
            title: "Implement worker dispatch".to_string(),
            body: "Wire up isolated worktree launches.".to_string(),
            acceptance: "All tests pass cleanly.".to_string(),
            size: Some("m".to_string()),
            state: NodeState::Ready,
            blocked_reason: None,
            assigned_role: Some("implementer".to_string()),
            superseded_by: None,
            revision: 1,
            is_leaf: true,
            dispatchable,
            needs_review: false,
            started_at: None,
            completed_at: None,
            created_at: now,
            updated_at: now,
            ancestors: vec![PlanAncestor {
                id: root_id,
                title: "Unified Plan Tree".to_string(),
                state: NodeState::InProgress,
                depth: 0,
                revision: 2,
                entries: vec![PlanEntryView {
                    id: boundary_id,
                    node_id: root_id,
                    position: 1,
                    kind: EntryKind::Boundary,
                    text: "Never mutate main checkout directly".to_string(),
                    rationale: Some("Parallel workers must be isolated".to_string()),
                    source: None,
                    attribution: Some(BoundaryAttribution::UserRequirement),
                    provisional: false,
                    blocking: false,
                    answer_entry_id: None,
                    revision: 1,
                    retired_at: None,
                    superseded_by: None,
                    created_at: now,
                    updated_at: now,
                }],
            }],
            entries: vec![],
            basis: vec![PlanBasisView {
                entry_id: boundary_id,
                node_id: root_id,
                kind: EntryKind::Boundary,
                text: "Never mutate main checkout directly".to_string(),
                recorded_revision: 1,
                current_revision: 1,
                retired: false,
                stale: false,
            }],
            dependencies: vec![],
            dependents: vec![],
            evidence: vec![],
            diagrams: vec![],
            children: vec![],
            attachments: vec![],
            worktree: None,
        }
    }

    #[test]
    fn assignment_prompt_includes_hierarchy_boundaries_acceptance_and_git_protocol() {
        let node = sample_node(true);
        let prompt = build_worker_assignment(&node);
        assert!(prompt.contains("Implement worker dispatch"));
        assert!(prompt.contains("Unified Plan Tree"));
        assert!(prompt.contains("Never mutate main checkout directly"));
        assert!(prompt.contains("All tests pass cleanly."));
        assert!(prompt.contains("sulion plan evidence"));
        assert!(prompt.contains("sulion plan edit"));
        assert!(prompt.contains("Do **NOT** merge into `main`"));
    }

    #[test]
    fn ensure_dispatchable_explains_exact_reason() {
        let mut node = sample_node(false);
        node.is_leaf = false;
        assert!(ensure_dispatchable(&node)
            .unwrap_err()
            .to_string()
            .contains("only leaf nodes"));

        let mut node = sample_node(false);
        node.state = NodeState::Draft;
        assert!(ensure_dispatchable(&node)
            .unwrap_err()
            .to_string()
            .contains("must be in 'ready' state"));

        let mut node = sample_node(false);
        node.dependencies.push(PlanDependencyView {
            node_id: Uuid::new_v4(),
            title: "Schema migration".to_string(),
            state: NodeState::InProgress,
        });
        assert!(ensure_dispatchable(&node)
            .unwrap_err()
            .to_string()
            .contains("unfinished dependency 'Schema migration'"));
    }
}
