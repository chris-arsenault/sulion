use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use sqlx::PgConnection;
use uuid::Uuid;

use super::read::load_ancestors;
use crate::db::Pool;
use crate::plans::entries;
use crate::plans::model::{
    ActiveWorkerSummary, NodeKind, NodeState, OpenQuestionView, PlanEventView, PlanNodeSummary,
    PlanTreeNode,
};
use crate::plans::read_snapshot;

#[derive(sqlx::FromRow)]
pub(super) struct TreeRawRow {
    pub id: Uuid,
    pub repo_name: String,
    pub parent_id: Option<Uuid>,
    pub root_id: Uuid,
    pub depth: i32,
    pub position: i32,
    pub kind: String,
    pub title: String,
    pub state: String,
    pub size: Option<String>,
    pub assigned_role: Option<String>,
    pub revision: i64,
    pub updated_at: DateTime<Utc>,
    pub open_questions: i32,
    pub dependency_count: i32,
    pub attached_pty_ids: Vec<Uuid>,
}

#[derive(sqlx::FromRow)]
struct ActiveWorkerRow {
    node_id: Uuid,
    pty_id: Uuid,
    role: Option<String>,
    agent: Option<String>,
    state: String,
    workspace_id: Option<Uuid>,
    branch_name: Option<String>,
    session_uuid: Option<Uuid>,
    started_at: DateTime<Utc>,
}

#[derive(sqlx::FromRow)]
struct OpenQuestionRow {
    id: Uuid,
    node_id: Uuid,
    position: i32,
    kind: String,
    text: String,
    rationale: Option<String>,
    source: Option<String>,
    attribution: Option<String>,
    provisional: bool,
    blocking: bool,
    answer_entry_id: Option<Uuid>,
    revision: i64,
    retired_at: Option<DateTime<Utc>>,
    superseded_by: Option<Uuid>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    node_title: String,
    ancestor_titles: Vec<String>,
}

pub async fn list_roots(
    pool: &Pool,
    repo_name: Option<&str>,
    include_closed: bool,
) -> anyhow::Result<Vec<PlanNodeSummary>> {
    let mut tx = read_snapshot(pool).await?;
    let rows = load_tree_raw(&mut tx, repo_name, None, include_closed).await?;
    let ready_set = load_ready_leaf_ids(&mut tx, repo_name, None, include_closed).await?;
    let all_ids: Vec<Uuid> = rows.iter().map(|r| r.id).collect();
    let workers = load_active_workers(&mut tx, &all_ids).await?;
    tx.commit().await?;

    let computed = compute_rollups(&rows, &ready_set)?;
    let mut out = Vec::new();
    for (idx, row) in rows.iter().enumerate() {
        if row.parent_id.is_some() {
            continue;
        }
        let state = NodeState::parse(&row.state)?;
        if !include_closed && state.is_terminal() {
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
            state,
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

pub async fn tree(
    pool: &Pool,
    repo_name: &str,
    root_id: Option<Uuid>,
    include_closed: bool,
) -> anyhow::Result<Vec<PlanTreeNode>> {
    let mut tx = read_snapshot(pool).await?;
    let true_root_override = if let Some(start_id) = root_id {
        ensure_node_in_repo(&mut tx, repo_name, start_id).await?;
        let anc = load_ancestors(&mut tx, start_id).await?;
        Some(anc.first().map(|a| a.id).unwrap_or(start_id))
    } else {
        None
    };

    let rows = load_tree_raw(&mut tx, Some(repo_name), root_id, include_closed).await?;
    let ready_set = load_ready_leaf_ids(&mut tx, Some(repo_name), root_id, include_closed).await?;
    let all_ids: Vec<Uuid> = rows.iter().map(|r| r.id).collect();
    let workers = load_active_workers(&mut tx, &all_ids).await?;
    tx.commit().await?;

    let computed = compute_rollups(&rows, &ready_set)?;

    // Determine which nodes to hide when !include_closed:
    // - always show non-canceled capability nodes (even when done_leaves == total_leaves)
    // - always hide canceled nodes (and their descendants)
    // - when listing whole repo (root_id.is_none()), hide terminal roots (and their subtrees)
    // - hide done task nodes whose direct parent is a capability
    let mut hidden_ids: HashSet<Uuid> = HashSet::new();
    if !include_closed {
        let kind_by_id: HashMap<Uuid, NodeKind> = rows
            .iter()
            .map(|r| Ok((r.id, NodeKind::parse(&r.kind)?)))
            .collect::<anyhow::Result<_>>()?;
        for row in &rows {
            let state = NodeState::parse(&row.state)?;
            let kind = kind_by_id[&row.id];
            let parent_hidden = row.parent_id.is_some_and(|pid| hidden_ids.contains(&pid));
            let hide_root = root_id.is_none() && row.parent_id.is_none() && state.is_terminal();
            let hide_done_task_under_cap = kind == NodeKind::Task
                && state == NodeState::Done
                && row
                    .parent_id
                    .and_then(|pid| kind_by_id.get(&pid))
                    .is_some_and(|&parent_kind| parent_kind == NodeKind::Capability);
            if parent_hidden
                || state == NodeState::Canceled
                || hide_root
                || hide_done_task_under_cap
            {
                hidden_ids.insert(row.id);
            }
        }
    }

    let mut out = Vec::new();
    for (idx, row) in rows.iter().enumerate() {
        if hidden_ids.contains(&row.id) {
            continue;
        }
        let r = &computed[idx];
        out.push(PlanTreeNode {
            depth: row.depth,
            root_id: true_root_override.unwrap_or(row.root_id),
            parent_id: row.parent_id,
            position: row.position,
            id: row.id,
            repo_name: row.repo_name.clone(),
            kind: NodeKind::parse(&row.kind)?,
            title: row.title.clone(),
            state: NodeState::parse(&row.state)?,
            size: row.size.clone(),
            assigned_role: row.assigned_role.clone(),
            is_leaf: r.is_leaf,
            total_leaves: r.total_leaves,
            done_leaves: r.done_leaves,
            blocked_leaves: r.blocked_leaves,
            open_questions: r.open_questions,
            dependency_count: row.dependency_count,
            active_worker: workers.get(&row.id).cloned(),
            attached_pty_ids: row.attached_pty_ids.clone(),
            updated_at: row.updated_at,
        });
    }
    Ok(out)
}

pub async fn ready_nodes(
    pool: &Pool,
    repo_name: &str,
    root_id: Option<Uuid>,
) -> anyhow::Result<Vec<PlanNodeSummary>> {
    let mut tx = read_snapshot(pool).await?;
    if let Some(rid) = root_id {
        ensure_node_in_repo(&mut tx, repo_name, rid).await?;
    }

    let rows = load_tree_raw(&mut tx, Some(repo_name), root_id, false).await?;
    let ready_set = load_ready_leaf_ids(&mut tx, Some(repo_name), root_id, false).await?;
    let ready_ids: Vec<Uuid> = rows
        .iter()
        .filter(|r| ready_set.contains(&r.id))
        .map(|r| r.id)
        .collect();
    let workers = load_active_workers(&mut tx, &ready_ids).await?;
    tx.commit().await?;

    let mut out = Vec::with_capacity(ready_ids.len());
    for row in rows {
        if !ready_set.contains(&row.id) {
            continue;
        }
        out.push(PlanNodeSummary {
            id: row.id,
            repo_name: row.repo_name,
            parent_id: row.parent_id,
            position: row.position,
            kind: NodeKind::parse(&row.kind)?,
            title: row.title,
            state: NodeState::parse(&row.state)?,
            size: row.size,
            assigned_role: row.assigned_role,
            revision: row.revision,
            is_leaf: true,
            total_leaves: 1,
            done_leaves: 0,
            blocked_leaves: 0,
            ready_leaves: 1,
            open_questions: row.open_questions,
            active_worker: workers.get(&row.id).cloned(),
            attached_pty_ids: row.attached_pty_ids,
            updated_at: row.updated_at,
        });
    }
    Ok(out)
}

pub async fn open_questions(
    pool: &Pool,
    repo_name: &str,
    root_id: Option<Uuid>,
) -> anyhow::Result<Vec<OpenQuestionView>> {
    let mut tx = read_snapshot(pool).await?;
    if let Some(rid) = root_id {
        ensure_node_in_repo(&mut tx, repo_name, rid).await?;
    }

    let rows: Vec<OpenQuestionRow> = sqlx::query_as(
        "WITH RECURSIVE scoped AS ( \
             SELECT n.id, n.parent_id, n.title, n.state, \
                    ARRAY[n.position] AS sort_path, \
                    ARRAY[n.id] AS id_path, \
                    ARRAY[]::TEXT[] AS anc_titles \
               FROM visible_plan_nodes($3) n \
              WHERE n.repo_name = $1 \
                AND n.state <> 'canceled' \
                AND ( \
                    ($2::uuid IS NULL AND n.parent_id IS NULL) \
                    OR ($2::uuid IS NOT NULL AND n.id = $2) \
                ) \
             UNION ALL \
             SELECT c.id, c.parent_id, c.title, c.state, \
                    s.sort_path || c.position, \
                    s.id_path || c.id, \
                    s.anc_titles || s.title \
               FROM visible_plan_nodes($3) c \
               JOIN scoped s ON c.parent_id = s.id \
              WHERE c.state <> 'canceled' \
                AND NOT (c.id = ANY(s.id_path)) \
         ) \
         SELECT e.id, e.node_id, e.position, e.kind, e.text, e.rationale, e.source, \
                e.attribution, e.provisional, e.blocking, e.answer_entry_id, e.revision, \
                e.retired_at, e.superseded_by, e.created_at, e.updated_at, \
                s.title AS node_title, \
                s.anc_titles AS ancestor_titles \
           FROM scoped s \
           JOIN plan_entries e ON e.node_id = s.id \
          WHERE e.kind = 'question' \
            AND e.retired_at IS NULL \
            AND e.answer_entry_id IS NULL \
          ORDER BY e.blocking DESC, s.sort_path ASC, e.position ASC, e.id ASC",
    )
    .bind(repo_name)
    .bind(root_id)
    .bind(crate::tenant::current())
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let entry = entries::EntryRow {
            id: row.id,
            node_id: row.node_id,
            position: row.position,
            kind: row.kind,
            text: row.text,
            rationale: row.rationale,
            source: row.source,
            attribution: row.attribution,
            provisional: row.provisional,
            blocking: row.blocking,
            answer_entry_id: row.answer_entry_id,
            revision: row.revision,
            retired_at: row.retired_at,
            superseded_by: row.superseded_by,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
        .into_view()?;
        out.push(OpenQuestionView {
            entry,
            node_title: row.node_title,
            ancestor_titles: row.ancestor_titles,
        });
    }
    Ok(out)
}

/// Resolve a user/agent node reference within a repository:
/// 1. Full UUID
/// 2. `#N` (1-based index among repo roots)
/// 3. Unique >=6-char hex UUID prefix
/// 4. Exact title match (case-sensitive first, then case-insensitive if unique)
pub async fn lookup_node(
    pool: &Pool,
    repo_name: Option<&str>,
    query: &str,
) -> anyhow::Result<Uuid> {
    let query = query.trim();
    anyhow::ensure!(!query.is_empty(), "node reference cannot be empty");
    let scope = crate::tenant::current();

    if let Ok(id) = Uuid::parse_str(query) {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS( \
                 SELECT 1 FROM visible_plan_nodes($3) \
                  WHERE id = $1 AND ($2::text IS NULL OR repo_name = $2) \
             )",
        )
        .bind(id)
        .bind(repo_name)
        .bind(&scope)
        .fetch_one(pool)
        .await?;
        anyhow::ensure!(exists, "plan node not found: {id}");
        return Ok(id);
    }

    if let Some(rest) = query.strip_prefix('#') {
        if let Ok(idx) = rest.parse::<usize>() {
            anyhow::ensure!(idx > 0, "root index must be >= 1");
            let roots: Vec<Uuid> = sqlx::query_scalar(
                "SELECT id FROM visible_plan_nodes($2) \
                  WHERE parent_id IS NULL \
                    AND ($1::text IS NULL OR repo_name = $1) \
                  ORDER BY position ASC, created_at ASC, id ASC",
            )
            .bind(repo_name)
            .bind(&scope)
            .fetch_all(pool)
            .await?;
            return roots
                .get(idx - 1)
                .copied()
                .ok_or_else(|| anyhow::anyhow!("no root node at #{idx}"));
        }
    }

    if let Some(id) = lookup_by_hex_prefix(pool, repo_name, query, &scope).await? {
        return Ok(id);
    }

    lookup_by_title(pool, repo_name, query, &scope).await
}

async fn lookup_by_hex_prefix(
    pool: &Pool,
    repo_name: Option<&str>,
    query: &str,
    scope: &str,
) -> anyhow::Result<Option<Uuid>> {
    let stripped: String = query.chars().filter(|c| *c != '-').collect();
    if !(6..=32).contains(&stripped.len()) || !stripped.chars().all(|c| c.is_ascii_hexdigit()) {
        return Ok(None);
    }
    let prefix = stripped.to_ascii_lowercase();
    let matches: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT id, title FROM visible_plan_nodes($3) \
          WHERE ($1::text IS NULL OR repo_name = $1) \
            AND replace(id::text, '-', '') LIKE $2 || '%' \
          ORDER BY updated_at DESC, id ASC \
          LIMIT 5",
    )
    .bind(repo_name)
    .bind(&prefix)
    .bind(scope)
    .fetch_all(pool)
    .await?;
    if matches.len() == 1 {
        return Ok(Some(matches[0].0));
    }
    if matches.len() > 1 {
        let candidates = matches
            .iter()
            .map(|(id, title)| format!("{} ({title})", &id.to_string()[..8]))
            .collect::<Vec<_>>()
            .join(", ");
        anyhow::bail!("ambiguous node prefix '{query}'; matches: {candidates}");
    }
    Ok(None)
}

async fn lookup_by_title(
    pool: &Pool,
    repo_name: Option<&str>,
    query: &str,
    scope: &str,
) -> anyhow::Result<Uuid> {
    let exact: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM visible_plan_nodes($3) \
          WHERE ($1::text IS NULL OR repo_name = $1) \
            AND title = $2 \
          ORDER BY (state NOT IN ('done', 'canceled')) DESC, updated_at DESC, id ASC",
    )
    .bind(repo_name)
    .bind(query)
    .bind(scope)
    .fetch_all(pool)
    .await?;
    if exact.len() == 1 {
        return Ok(exact[0]);
    }
    if exact.len() > 1 {
        anyhow::bail!(
            "multiple plan nodes are titled '{query}'; use a UUID prefix to disambiguate"
        );
    }

    let ci: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM visible_plan_nodes($3) \
          WHERE ($1::text IS NULL OR repo_name = $1) \
            AND lower(title) = lower($2) \
          ORDER BY (state NOT IN ('done', 'canceled')) DESC, updated_at DESC, id ASC",
    )
    .bind(repo_name)
    .bind(query)
    .bind(scope)
    .fetch_all(pool)
    .await?;
    if ci.len() == 1 {
        return Ok(ci[0]);
    }
    if ci.len() > 1 {
        anyhow::bail!(
            "multiple plan nodes match title '{query}'; use a UUID prefix to disambiguate"
        );
    }

    anyhow::bail!("plan node not found: '{query}'")
}

pub async fn events(pool: &Pool, node_id: Uuid) -> anyhow::Result<Vec<PlanEventView>> {
    Ok(sqlx::query_as(
        "SELECT id, node_id, event_type, actor_kind, pty_session_id, \
                agent_session_uuid, from_state, to_state, note, \
                from_title, to_title, node_revision, change_detail, created_at \
           FROM plan_events \
          WHERE node_id = $1 \
            AND node_id IN (SELECT id FROM visible_plan_nodes($2)) \
          ORDER BY created_at DESC, id DESC",
    )
    .bind(node_id)
    .bind(crate::tenant::current())
    .fetch_all(pool)
    .await?)
}

async fn ensure_node_in_repo(
    connection: &mut PgConnection,
    repo_name: &str,
    node_id: Uuid,
) -> anyhow::Result<()> {
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS( \
             SELECT 1 FROM visible_plan_nodes($3) \
              WHERE id = $1 AND repo_name = $2 \
         )",
    )
    .bind(node_id)
    .bind(repo_name)
    .bind(crate::tenant::current())
    .fetch_one(connection)
    .await?;
    anyhow::ensure!(exists, "plan node not found in repo {repo_name}: {node_id}");
    Ok(())
}

pub(super) struct NodeRollup {
    pub is_leaf: bool,
    pub total_leaves: i32,
    pub done_leaves: i32,
    pub blocked_leaves: i32,
    pub ready_leaves: i32,
    pub open_questions: i32,
}

pub(super) fn compute_rollups(
    rows: &[TreeRawRow],
    ready_set: &HashSet<Uuid>,
) -> anyhow::Result<Vec<NodeRollup>> {
    let index_by_id: HashMap<Uuid, usize> = rows
        .iter()
        .enumerate()
        .map(|(idx, r)| (r.id, idx))
        .collect();

    let mut has_active_child = vec![false; rows.len()];
    let mut active_children: Vec<Vec<usize>> = vec![Vec::new(); rows.len()];
    for (idx, row) in rows.iter().enumerate() {
        let state = NodeState::parse(&row.state)?;
        if let Some(pid) = row.parent_id {
            if let Some(&pidx) = index_by_id.get(&pid) {
                if state != NodeState::Canceled {
                    has_active_child[pidx] = true;
                    active_children[pidx].push(idx);
                }
            }
        }
    }

    let mut rollups: Vec<NodeRollup> = rows
        .iter()
        .map(|row| NodeRollup {
            is_leaf: true,
            total_leaves: 0,
            done_leaves: 0,
            blocked_leaves: 0,
            ready_leaves: 0,
            open_questions: row.open_questions,
        })
        .collect();

    // Rows are in pre-order (parents always precede children), so reverse order
    // computes every child before its parent.
    for idx in (0..rows.len()).rev() {
        let state = NodeState::parse(&rows[idx].state)?;
        let kind = NodeKind::parse(&rows[idx].kind)?;
        let is_leaf = !has_active_child[idx];
        rollups[idx].is_leaf = is_leaf;
        if is_leaf {
            if kind == NodeKind::Task && state != NodeState::Canceled {
                rollups[idx].total_leaves = 1;
                rollups[idx].done_leaves = i32::from(state == NodeState::Done);
                rollups[idx].blocked_leaves = i32::from(state == NodeState::Blocked);
                rollups[idx].ready_leaves = i32::from(ready_set.contains(&rows[idx].id));
            }
        } else {
            let mut total = 0;
            let mut done = 0;
            let mut blocked = 0;
            let mut ready = 0;
            let mut questions = rows[idx].open_questions;
            for &cidx in &active_children[idx] {
                total += rollups[cidx].total_leaves;
                done += rollups[cidx].done_leaves;
                blocked += rollups[cidx].blocked_leaves;
                ready += rollups[cidx].ready_leaves;
                questions += rollups[cidx].open_questions;
            }
            rollups[idx].total_leaves = total;
            rollups[idx].done_leaves = done;
            rollups[idx].blocked_leaves = blocked;
            rollups[idx].ready_leaves = ready;
            rollups[idx].open_questions = questions;
        }
    }

    Ok(rollups)
}

pub(super) async fn load_tree_raw(
    connection: &mut PgConnection,
    repo_name: Option<&str>,
    root_id: Option<Uuid>,
    include_closed_roots: bool,
) -> anyhow::Result<Vec<TreeRawRow>> {
    Ok(sqlx::query_as(
        "WITH RECURSIVE tree AS ( \
             SELECT n.id, n.repo_name, n.parent_id, n.id AS root_id, \
                    0::INT AS depth, n.position, n.kind, n.title, n.state, n.size, \
                    n.assigned_role, n.revision, n.updated_at, \
                    ARRAY[n.position] AS sort_path, \
                    ARRAY[n.id] AS id_path \
               FROM visible_plan_nodes($3) n \
              WHERE ($1::text IS NULL OR n.repo_name = $1) \
                AND ( \
                    ($2::uuid IS NULL AND n.parent_id IS NULL \
                     AND ($4::bool OR n.state NOT IN ('done', 'canceled'))) \
                    OR ($2::uuid IS NOT NULL AND n.id = $2) \
                ) \
             UNION ALL \
             SELECT c.id, c.repo_name, c.parent_id, t.root_id, \
                    t.depth + 1, c.position, c.kind, c.title, c.state, c.size, \
                    c.assigned_role, c.revision, c.updated_at, \
                    t.sort_path || c.position, \
                    t.id_path || c.id \
               FROM visible_plan_nodes($3) c \
               JOIN tree t ON c.parent_id = t.id \
              WHERE NOT (c.id = ANY(t.id_path)) \
         ) \
         SELECT t.id, t.repo_name, t.parent_id, t.root_id, t.depth, t.position, \
                t.kind, t.title, t.state, t.size, t.assigned_role, t.revision, t.updated_at, \
                COALESCE(q.cnt, 0)::INT AS open_questions, \
                COALESCE(d.cnt, 0)::INT AS dependency_count, \
                COALESCE(a.pty_ids, ARRAY[]::UUID[]) AS attached_pty_ids \
           FROM tree t \
           LEFT JOIN LATERAL ( \
               SELECT COUNT(*) AS cnt \
                 FROM plan_entries e \
                WHERE e.node_id = t.id \
                  AND e.kind = 'question' \
                  AND e.retired_at IS NULL \
                  AND e.answer_entry_id IS NULL \
           ) q ON TRUE \
           LEFT JOIN LATERAL ( \
               SELECT COUNT(*) AS cnt \
                 FROM plan_dependencies dep \
                WHERE dep.node_id = t.id \
           ) d ON TRUE \
           LEFT JOIN LATERAL ( \
               SELECT ARRAY_AGG(pa.pty_session_id ORDER BY pa.claimed DESC, pa.attached_at ASC) AS pty_ids \
                 FROM plan_attachments pa \
                WHERE pa.node_id = t.id AND pa.detached_at IS NULL \
           ) a ON TRUE \
          ORDER BY t.repo_name ASC, t.sort_path ASC, t.id ASC",
    )
    .bind(repo_name)
    .bind(root_id)
    .bind(crate::tenant::current())
    .bind(include_closed_roots)
    .fetch_all(connection)
    .await?)
}

/// Canonical SQL definition of ready, dispatchable leaf nodes:
/// - leaf node (`NOT EXISTS` non-canceled child)
/// - `state = 'ready'`
/// - no active `claimed = TRUE` attachment
/// - ALL `plan_dependencies` targets are `state = 'done'`
/// - NO open blocking `question` entry on self or any ancestor
/// - NO `canceled` ancestor
pub(super) async fn load_ready_leaf_ids(
    connection: &mut PgConnection,
    repo_name: Option<&str>,
    root_id: Option<Uuid>,
    include_closed_roots: bool,
) -> anyhow::Result<HashSet<Uuid>> {
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "WITH RECURSIVE scope_nodes AS ( \
             SELECT n.id, n.parent_id, n.kind, n.state, ARRAY[n.id] AS id_path \
               FROM visible_plan_nodes($3) n \
              WHERE ($1::text IS NULL OR n.repo_name = $1) \
                AND ( \
                    ($2::uuid IS NULL AND n.parent_id IS NULL \
                     AND ($4::bool OR n.state NOT IN ('done', 'canceled'))) \
                    OR ($2::uuid IS NOT NULL AND n.id = $2) \
                ) \
             UNION ALL \
             SELECT c.id, c.parent_id, c.kind, c.state, s.id_path || c.id \
               FROM visible_plan_nodes($3) c \
               JOIN scope_nodes s ON c.parent_id = s.id \
              WHERE NOT (c.id = ANY(s.id_path)) \
         ), \
         ancestors AS ( \
             SELECT n.id AS node_id, n.id AS anc_id, n.parent_id, ARRAY[n.id] AS path \
               FROM scope_nodes n \
              WHERE n.kind = 'task' AND n.state = 'ready' \
             UNION ALL \
             SELECT a.node_id, p.id AS anc_id, p.parent_id, a.path || p.id \
               FROM ancestors a \
               JOIN plan_nodes p ON p.id = a.parent_id \
              WHERE NOT (p.id = ANY(a.path)) \
         ) \
         SELECT n.id \
           FROM scope_nodes n \
          WHERE n.kind = 'task' \
            AND n.state = 'ready' \
            AND NOT EXISTS ( \
                SELECT 1 FROM plan_nodes c \
                 WHERE c.parent_id = n.id AND c.state <> 'canceled' \
            ) \
            AND NOT EXISTS ( \
                SELECT 1 FROM plan_attachments a \
                 WHERE a.node_id = n.id AND a.detached_at IS NULL AND a.claimed = TRUE \
            ) \
            AND NOT EXISTS ( \
                SELECT 1 FROM plan_dependencies d \
                JOIN plan_nodes dep ON dep.id = d.depends_on_id \
                 WHERE d.node_id = n.id AND dep.state <> 'done' \
            ) \
            AND NOT EXISTS ( \
                SELECT 1 FROM ancestors anc \
                JOIN plan_entries e ON e.node_id = anc.anc_id \
                 WHERE anc.node_id = n.id \
                   AND e.kind = 'question' \
                   AND e.blocking = TRUE \
                   AND e.retired_at IS NULL \
                   AND e.answer_entry_id IS NULL \
            ) \
            AND NOT EXISTS ( \
                SELECT 1 FROM ancestors anc \
                JOIN plan_nodes p ON p.id = anc.anc_id \
                 WHERE anc.node_id = n.id AND p.state = 'canceled' \
            )",
    )
    .bind(repo_name)
    .bind(root_id)
    .bind(crate::tenant::current())
    .bind(include_closed_roots)
    .fetch_all(connection)
    .await?;
    Ok(ids.into_iter().collect())
}

pub(super) async fn load_active_workers(
    connection: &mut PgConnection,
    node_ids: &[Uuid],
) -> anyhow::Result<HashMap<Uuid, ActiveWorkerSummary>> {
    if node_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows: Vec<ActiveWorkerRow> = sqlx::query_as(
        "SELECT a.node_id, \
                a.pty_session_id AS pty_id, \
                o.project_role AS role, \
                p.agent_runtime_agent AS agent, \
                p.state, \
                COALESCE(a.workspace_id, p.workspace_id) AS workspace_id, \
                w.branch_name, \
                COALESCE(p.current_session_uuid, a.agent_session_uuid) AS session_uuid, \
                a.attached_at AS started_at \
           FROM plan_attachments a \
           JOIN pty_sessions p ON p.id = a.pty_session_id \
           LEFT JOIN session_owners o ON o.id = p.id \
           LEFT JOIN workspaces w ON w.id = COALESCE(a.workspace_id, p.workspace_id) \
          WHERE a.node_id = ANY($1) \
            AND a.detached_at IS NULL \
            AND a.claimed = TRUE",
    )
    .bind(node_ids)
    .fetch_all(connection)
    .await?;

    Ok(rows
        .into_iter()
        .map(|row| {
            (
                row.node_id,
                ActiveWorkerSummary {
                    pty_id: row.pty_id,
                    role: row.role,
                    agent: row.agent,
                    state: row.state,
                    workspace_id: row.workspace_id,
                    branch_name: row.branch_name,
                    session_uuid: row.session_uuid,
                    started_at: row.started_at,
                },
            )
        })
        .collect())
}
