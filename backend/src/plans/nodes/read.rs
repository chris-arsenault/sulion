use std::collections::HashMap;

use sqlx::{PgConnection, Postgres, Transaction};
use uuid::Uuid;

use super::queries::{compute_rollups, load_active_workers, load_ready_leaf_ids, load_tree_raw};
use crate::db::Pool;
use crate::plans::model::{
    EntryKind, NodeKind, NodeState, PlanAncestor, PlanAttachmentView, PlanNodeSummary,
    PlanNodeView, PlanWorktreeView,
};
use crate::plans::{
    dependencies, diagrams, entries, evidence, read_snapshot, NodeRow, NODE_COLUMNS,
};

#[derive(sqlx::FromRow)]
struct AncestorRow {
    id: Uuid,
    kind: String,
    title: String,
    body: String,
    state: String,
    depth: i32,
    revision: i64,
}

pub async fn get_node(pool: &Pool, node_id: Uuid) -> anyhow::Result<PlanNodeView> {
    let mut tx = read_snapshot(pool).await?;
    let view = read_node_in_tx(&mut tx, node_id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("plan node not found: {node_id}"))?;
    tx.commit().await?;
    Ok(view)
}

pub(crate) async fn read_node_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    node_id: Uuid,
) -> anyhow::Result<Option<PlanNodeView>> {
    let row: Option<NodeRow> = sqlx::query_as(&format!(
        "SELECT {NODE_COLUMNS} FROM visible_plan_nodes($2) WHERE id = $1"
    ))
    .bind(node_id)
    .bind(crate::tenant::current())
    .fetch_optional(&mut **tx)
    .await?;
    let Some(row) = row else { return Ok(None) };

    let ancestors = load_ancestors(&mut *tx, node_id).await?;
    let depth = ancestors.len() as i32;
    let root_id = ancestors.first().map(|a| a.id).unwrap_or(row.id);

    let own_entries = entries::load_entries(&mut *tx, node_id).await?;
    let basis = entries::load_basis(&mut *tx, node_id).await?;
    let needs_review = basis.iter().any(|b| b.stale);
    let deps = dependencies::load_dependencies(&mut *tx, node_id).await?;
    let dependents = dependencies::load_dependents(&mut *tx, node_id).await?;
    let ev = evidence::load_evidence(&mut *tx, node_id).await?;
    let diags = diagrams::node_diagrams(&mut *tx, &row.repo_name, node_id).await?;
    let active_attachments: Vec<PlanAttachmentView> = sqlx::query_as(
        "SELECT id, node_id, pty_session_id, agent_session_uuid, workspace_id, \
                claimed, attached_at, detached_at \
           FROM plan_attachments \
          WHERE node_id = $1 AND detached_at IS NULL \
          ORDER BY claimed DESC, attached_at ASC",
    )
    .bind(node_id)
    .fetch_all(&mut **tx)
    .await?;

    let worktree = load_worktree(&mut *tx, node_id, &active_attachments).await?;
    let children = load_direct_child_summaries(&mut *tx, &row.repo_name, node_id).await?;
    let is_leaf = !children.iter().any(|c| c.state != NodeState::Canceled);

    let kind = NodeKind::parse(&row.kind)?;
    let state = NodeState::parse(&row.state)?;
    let has_active_claim = active_attachments.iter().any(|a| a.claimed);
    let all_deps_done = deps.iter().all(|d| d.state == NodeState::Done);
    let has_blocking_question_here = own_entries.iter().any(|e| {
        e.kind == EntryKind::Question
            && e.blocking
            && e.retired_at.is_none()
            && e.answer_entry_id.is_none()
    });
    let has_blocking_question_in_ancestors = ancestors.iter().any(|a| {
        a.entries.iter().any(|e| {
            e.kind == EntryKind::Question
                && e.blocking
                && e.retired_at.is_none()
                && e.answer_entry_id.is_none()
        })
    });
    let has_canceled_ancestor = ancestors.iter().any(|a| a.state == NodeState::Canceled);

    let dispatchable = kind == NodeKind::Task
        && is_leaf
        && state == NodeState::Ready
        && !has_active_claim
        && all_deps_done
        && !has_blocking_question_here
        && !has_blocking_question_in_ancestors
        && !has_canceled_ancestor;

    Ok(Some(PlanNodeView {
        id: row.id,
        repo_name: row.repo_name,
        parent_id: row.parent_id,
        root_id,
        depth,
        position: row.position,
        kind,
        title: row.title,
        body: row.body,
        acceptance: row.acceptance,
        size: row.size,
        state,
        blocked_reason: row.blocked_reason,
        assigned_role: row.assigned_role,
        superseded_by: row.superseded_by,
        revision: row.revision,
        is_leaf,
        dispatchable,
        needs_review,
        started_at: row.started_at,
        completed_at: row.completed_at,
        created_at: row.created_at,
        updated_at: row.updated_at,
        ancestors,
        entries: own_entries,
        basis,
        dependencies: deps,
        dependents,
        evidence: ev,
        diagrams: diags,
        children,
        attachments: active_attachments,
        worktree,
    }))
}

pub(super) async fn load_ancestors(
    connection: &mut PgConnection,
    node_id: Uuid,
) -> anyhow::Result<Vec<PlanAncestor>> {
    let rows: Vec<AncestorRow> = sqlx::query_as(
        "WITH RECURSIVE chain AS ( \
             SELECT id, parent_id, kind, title, body, state, revision, 0 AS steps_up, ARRAY[id] AS path \
               FROM visible_plan_nodes($2) WHERE id = $1 \
             UNION ALL \
             SELECT p.id, p.parent_id, p.kind, p.title, p.body, p.state, p.revision, c.steps_up + 1, c.path || p.id \
               FROM visible_plan_nodes($2) p \
               JOIN chain c ON p.id = c.parent_id \
              WHERE NOT (p.id = ANY(c.path)) \
         ) \
         SELECT id, kind, title, body, state, \
                (MAX(steps_up) OVER () - steps_up)::INT AS depth, \
                revision \
           FROM chain \
          WHERE id <> $1 \
          ORDER BY steps_up DESC",
    )
    .bind(node_id)
    .bind(crate::tenant::current())
    .fetch_all(&mut *connection)
    .await?;

    if rows.is_empty() {
        return Ok(Vec::new());
    }

    let anc_ids: Vec<Uuid> = rows.iter().map(|r| r.id).collect();
    let all_entries = entries::load_inherited_entries_for_nodes(connection, &anc_ids).await?;
    let mut by_node: HashMap<Uuid, Vec<_>> = HashMap::new();
    for entry in all_entries {
        by_node.entry(entry.node_id).or_default().push(entry);
    }

    rows.into_iter()
        .map(|row| {
            Ok(PlanAncestor {
                id: row.id,
                kind: NodeKind::parse(&row.kind)?,
                title: row.title,
                body: row.body,
                state: NodeState::parse(&row.state)?,
                depth: row.depth,
                revision: row.revision,
                entries: by_node.remove(&row.id).unwrap_or_default(),
            })
        })
        .collect()
}

async fn load_worktree(
    connection: &mut PgConnection,
    node_id: Uuid,
    attachments: &[PlanAttachmentView],
) -> anyhow::Result<Option<PlanWorktreeView>> {
    let direct: Option<PlanWorktreeView> = sqlx::query_as(
        "SELECT id AS workspace_id, branch_name, path, state, merge_target \
           FROM workspaces \
          WHERE plan_node_id = $1 AND state <> 'deleted' \
          ORDER BY created_at DESC \
          LIMIT 1",
    )
    .bind(node_id)
    .fetch_optional(&mut *connection)
    .await?;
    if direct.is_some() {
        return Ok(direct);
    }
    if let Some(ws_id) = attachments
        .iter()
        .find(|a| a.claimed)
        .and_then(|a| a.workspace_id)
    {
        return Ok(sqlx::query_as(
            "SELECT id AS workspace_id, branch_name, path, state, merge_target \
               FROM workspaces \
              WHERE id = $1 AND state <> 'deleted'",
        )
        .bind(ws_id)
        .fetch_optional(connection)
        .await?);
    }
    Ok(None)
}

async fn load_direct_child_summaries(
    connection: &mut PgConnection,
    repo_name: &str,
    parent_id: Uuid,
) -> anyhow::Result<Vec<PlanNodeSummary>> {
    let rows = load_tree_raw(&mut *connection, Some(repo_name), Some(parent_id), true).await?;
    let ready_set =
        load_ready_leaf_ids(&mut *connection, Some(repo_name), Some(parent_id), true).await?;
    let direct_ids: Vec<Uuid> = rows
        .iter()
        .filter(|r| r.parent_id == Some(parent_id))
        .map(|r| r.id)
        .collect();
    if direct_ids.is_empty() {
        return Ok(Vec::new());
    }
    let workers = load_active_workers(&mut *connection, &direct_ids).await?;
    let computed = compute_rollups(&rows, &ready_set)?;

    let mut out = Vec::with_capacity(direct_ids.len());
    for (idx, row) in rows.iter().enumerate() {
        if row.parent_id != Some(parent_id) {
            continue;
        }
        let r = &computed[idx];
        out.push(PlanNodeSummary {
            id: row.id,
            repo_name: row.repo_name.clone(),
            parent_id: row.parent_id,
            position: row.position,
            kind: NodeKind::parse(&row.kind)?,
            title: row.title.clone(),
            state: NodeState::parse(&row.state)?,
            size: row.size.clone(),
            assigned_role: row.assigned_role.clone(),
            revision: row.revision,
            is_leaf: r.is_leaf,
            total_leaves: r.total_leaves,
            done_leaves: r.done_leaves,
            blocked_leaves: r.blocked_leaves,
            ready_leaves: r.ready_leaves,
            open_questions: r.open_questions,
            active_worker: workers.get(&row.id).cloned(),
            attached_pty_ids: row.attached_pty_ids.clone(),
            updated_at: row.updated_at,
        });
    }
    Ok(out)
}
