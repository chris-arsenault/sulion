mod queries;
mod read;

use serde_json::json;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

pub use queries::{events, list_roots, lookup_node, open_questions, ready_nodes, tree};
pub use read::get_node;
#[allow(unused_imports)]
pub(crate) use read::read_node_in_tx;

use super::model::{
    CreateNodeInput, EditNodeInput, MoveNodeInput, NodeKind, NodeState, PlanActor, PlanNodeView,
    RevisionConflict,
};
use super::{
    attachments, clean_note, insert_event, lock_visible_node, required_text, validate_actor,
    validate_optional_role, validate_optional_size, NodeRow, MAX_NOTE_CHARS, MAX_TITLE_CHARS,
};
use crate::db::Pool;

pub async fn create_node(
    pool: &Pool,
    input: CreateNodeInput,
    actor: &PlanActor,
) -> anyhow::Result<PlanNodeView> {
    validate_actor(actor)?;
    let attach = input.attach_current_pty;
    let mut tx = pool.begin().await?;
    let node_id = create_node_in_tx(&mut tx, input, actor).await?;
    if attach {
        if let Some(pty_id) = actor.pty_session_id {
            attachments::attach_in_tx(&mut tx, node_id, pty_id, actor, false).await?;
        }
    }
    tx.commit().await?;
    get_node(pool, node_id).await
}

pub(crate) async fn create_node_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    input: CreateNodeInput,
    actor: &PlanActor,
) -> anyhow::Result<Uuid> {
    let scope = crate::tenant::current();
    anyhow::ensure!(
        scope != "*",
        "creating plan nodes requires a concrete tenant scope"
    );

    let repo_name = required_text(&input.repo_name, "repo name", MAX_TITLE_CHARS)?;
    let title = required_text(&input.title, "node title", MAX_TITLE_CHARS)?;
    let body = input.body.trim().to_string();
    let acceptance = input.acceptance.trim().to_string();
    let size = validate_optional_size(input.size.as_deref())?;
    let assigned_role = validate_optional_role(input.assigned_role.as_deref())?;
    let kind = input.kind;
    let state = input.state.unwrap_or(NodeState::Draft);
    anyhow::ensure!(
        state.valid_for(kind),
        "state '{state}' is not valid for {kind} nodes (allowed: {})",
        NodeState::allowed_for(kind)
    );
    let note = clean_note(input.note.as_deref())?;

    if let Some(parent_id) = input.parent_id {
        let parent = lock_visible_node(tx, parent_id).await?;
        anyhow::ensure!(
            parent.repo_name == repo_name,
            "parent node {parent_id} belongs to repo '{}' instead of '{repo_name}'",
            parent.repo_name
        );
        anyhow::ensure!(
            parent.state != "canceled",
            "cannot create a child under canceled node {parent_id}"
        );
        let parent_kind = NodeKind::parse(&parent.kind)?;
        anyhow::ensure!(
            !(kind == NodeKind::Capability && parent_kind == NodeKind::Task),
            "a capability cannot be nested under a task"
        );
    }

    let position: i32 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(position), 0)::INT + 1 \
           FROM plan_nodes \
          WHERE repo_name = $1 AND parent_id IS NOT DISTINCT FROM $2",
    )
    .bind(&repo_name)
    .bind(input.parent_id)
    .fetch_one(&mut **tx)
    .await?;

    let node_id = Uuid::new_v4();
    let started = state == NodeState::InProgress;
    let completed = state.is_terminal();

    sqlx::query(
        "INSERT INTO plan_nodes ( \
             id, repo_name, parent_id, position, kind, title, body, acceptance, \
             size, state, assigned_role, revision, owner_id, \
             created_by_pty_id, created_by_agent_session_uuid, \
             started_at, completed_at, created_at, updated_at \
         ) VALUES ( \
             $1, $2, $3, $4, $5, $6, $7, $8, \
             $9, $10, $11, 1, \
             COALESCE( \
                 (SELECT id FROM session_owners WHERE id = $12), \
                 tenant_root($13) \
             ), \
             $12, $14, \
             CASE WHEN $15 THEN NOW() ELSE NULL END, \
             CASE WHEN $16 THEN NOW() ELSE NULL END, \
             NOW(), NOW() \
         )",
    )
    .bind(node_id)
    .bind(&repo_name)
    .bind(input.parent_id)
    .bind(position)
    .bind(kind.as_str())
    .bind(&title)
    .bind(&body)
    .bind(&acceptance)
    .bind(size.as_deref())
    .bind(state.as_str())
    .bind(assigned_role.as_deref())
    .bind(actor.pty_session_id)
    .bind(&scope)
    .bind(actor.agent_session_uuid)
    .bind(started)
    .bind(completed)
    .execute(&mut **tx)
    .await?;

    insert_event(
        tx,
        node_id,
        "node_created",
        actor,
        None,
        Some(state.as_str()),
        note.as_deref(),
        None,
        Some(&title),
        Some(1),
        Some(json!({
            "parent_id": input.parent_id,
            "position": position,
            "kind": kind.as_str(),
        })),
    )
    .await?;

    Ok(node_id)
}

pub async fn edit_node(
    pool: &Pool,
    node_id: Uuid,
    input: EditNodeInput,
    actor: &PlanActor,
) -> anyhow::Result<PlanNodeView> {
    validate_actor(actor)?;
    let mut tx = pool.begin().await?;
    edit_node_in_tx(&mut tx, node_id, input, actor).await?;
    tx.commit().await?;
    get_node(pool, node_id).await
}

pub(crate) async fn edit_node_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    node_id: Uuid,
    input: EditNodeInput,
    actor: &PlanActor,
) -> anyhow::Result<()> {
    let current = lock_visible_node(tx, node_id).await?;
    if let Some(expected) = input.revision {
        if expected != current.revision {
            return Err(RevisionConflict {
                node_id,
                expected,
                current: current.revision,
            }
            .into());
        }
    }

    let (current_kind, new_kind, current_state, new_state) =
        resolve_kind_and_state(tx, node_id, &current, input.kind, input.state).await?;

    let new_title = match input.title.as_deref() {
        Some(value) => required_text(value, "node title", MAX_TITLE_CHARS)?,
        None => current.title.clone(),
    };
    let new_body = match input.body {
        Some(value) => value.trim().to_string(),
        None => current.body.clone(),
    };
    let new_acceptance = match input.acceptance {
        Some(value) => value.trim().to_string(),
        None => current.acceptance.clone(),
    };
    let new_size = match input.size.as_deref() {
        Some(raw) => validate_optional_size(Some(raw))?,
        None => current.size.clone(),
    };
    let new_assigned_role = match input.assigned_role.as_deref() {
        Some(raw) => validate_optional_role(Some(raw))?,
        None => current.assigned_role.clone(),
    };
    let new_blocked_reason = match input.blocked_reason.as_deref() {
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(required_text(trimmed, "blocked reason", MAX_NOTE_CHARS)?)
            }
        }
        None if new_state != NodeState::Blocked => None,
        None => current.blocked_reason.clone(),
    };
    let new_superseded_by = resolve_superseded_by(
        tx,
        node_id,
        &current.repo_name,
        input.superseded_by,
        current.superseded_by,
    )
    .await?;

    let note = clean_note(input.note.as_deref())?;
    let started_now = new_state == NodeState::InProgress && current.started_at.is_none();
    let is_terminal = new_state.is_terminal();

    let new_revision: i64 = sqlx::query_scalar(
        "UPDATE plan_nodes \
            SET kind = $2, \
                title = $3, \
                body = $4, \
                acceptance = $5, \
                size = $6, \
                state = $7, \
                blocked_reason = $8, \
                assigned_role = $9, \
                superseded_by = $10, \
                revision = revision + 1, \
                started_at = CASE WHEN $11 THEN NOW() ELSE started_at END, \
                completed_at = CASE WHEN $12 THEN COALESCE(completed_at, NOW()) ELSE NULL END, \
                updated_at = NOW() \
          WHERE id = $1 \
          RETURNING revision",
    )
    .bind(node_id)
    .bind(new_kind.as_str())
    .bind(&new_title)
    .bind(&new_body)
    .bind(&new_acceptance)
    .bind(new_size.as_deref())
    .bind(new_state.as_str())
    .bind(new_blocked_reason.as_deref())
    .bind(new_assigned_role.as_deref())
    .bind(new_superseded_by)
    .bind(started_now)
    .bind(is_terminal)
    .fetch_one(&mut **tx)
    .await?;

    let state_changed = new_state != current_state;
    let kind_changed = new_kind != current_kind;
    let renamed = new_title != current.title;
    let event_type = if state_changed {
        "node_state_changed"
    } else {
        "node_edited"
    };
    let change_detail = kind_changed.then(|| {
        json!({
            "from_kind": current_kind.as_str(),
            "to_kind": new_kind.as_str(),
        })
    });

    insert_event(
        tx,
        node_id,
        event_type,
        actor,
        state_changed.then_some(current_state.as_str()),
        state_changed.then_some(new_state.as_str()),
        note.as_deref(),
        renamed.then_some(current.title.as_str()),
        renamed.then_some(new_title.as_str()),
        Some(new_revision),
        change_detail,
    )
    .await?;

    Ok(())
}

async fn resolve_kind_and_state(
    tx: &mut Transaction<'_, Postgres>,
    node_id: Uuid,
    current: &NodeRow,
    requested_kind: Option<NodeKind>,
    requested_state: Option<NodeState>,
) -> anyhow::Result<(NodeKind, NodeKind, NodeState, NodeState)> {
    let current_kind = NodeKind::parse(&current.kind)?;
    let current_state = NodeState::parse(&current.state)?;
    let new_kind = requested_kind.unwrap_or(current_kind);

    let new_state = if new_kind != current_kind {
        match (current_kind, new_kind) {
            (NodeKind::Capability, NodeKind::Task) => {
                let has_cap_child: bool = sqlx::query_scalar(
                    "SELECT EXISTS( \
                         SELECT 1 FROM plan_nodes \
                          WHERE parent_id = $1 AND kind = 'capability' \
                     )",
                )
                .bind(node_id)
                .fetch_one(&mut **tx)
                .await?;
                anyhow::ensure!(
                    !has_cap_child,
                    "cannot convert capability {node_id} to a task while it has capability children"
                );
                requested_state.unwrap_or(match current_state {
                    NodeState::Active => NodeState::InProgress,
                    other => other,
                })
            }
            (NodeKind::Task, NodeKind::Capability) => {
                if let Some(parent_id) = current.parent_id {
                    let parent_kind: String =
                        sqlx::query_scalar("SELECT kind FROM plan_nodes WHERE id = $1")
                            .bind(parent_id)
                            .fetch_one(&mut **tx)
                            .await?;
                    anyhow::ensure!(
                        parent_kind != "task",
                        "a capability cannot be nested under a task"
                    );
                }
                let has_active_claim: bool = sqlx::query_scalar(
                    "SELECT EXISTS( \
                         SELECT 1 FROM plan_attachments \
                          WHERE node_id = $1 AND detached_at IS NULL AND claimed = TRUE \
                     )",
                )
                .bind(node_id)
                .fetch_one(&mut **tx)
                .await?;
                anyhow::ensure!(
                    !has_active_claim,
                    "cannot convert task {node_id} to a capability while an active worker holds a claim on it"
                );
                let has_active_worktree: bool = sqlx::query_scalar(
                    "SELECT EXISTS( \
                         SELECT 1 FROM workspaces \
                          WHERE plan_node_id = $1 AND kind = 'worktree' AND state <> 'deleted' \
                     )",
                )
                .bind(node_id)
                .fetch_one(&mut **tx)
                .await?;
                anyhow::ensure!(
                    !has_active_worktree,
                    "cannot convert task {node_id} to a capability while it has an active plan worktree"
                );
                requested_state.unwrap_or(match current_state {
                    NodeState::Ready | NodeState::InProgress | NodeState::Blocked => {
                        NodeState::Active
                    }
                    other => other,
                })
            }
            _ => requested_state.unwrap_or(current_state),
        }
    } else {
        requested_state.unwrap_or(current_state)
    };

    anyhow::ensure!(
        new_state.valid_for(new_kind),
        "state '{new_state}' is not valid for {new_kind} nodes (allowed: {})",
        NodeState::allowed_for(new_kind)
    );

    Ok((current_kind, new_kind, current_state, new_state))
}

async fn resolve_superseded_by(
    tx: &mut Transaction<'_, Postgres>,
    node_id: Uuid,
    repo_name: &str,
    requested: Option<Uuid>,
    current: Option<Uuid>,
) -> anyhow::Result<Option<Uuid>> {
    let Some(sup_id) = requested else {
        return Ok(current);
    };
    anyhow::ensure!(sup_id != node_id, "a node cannot supersede itself");
    let sup_repo: Option<String> =
        sqlx::query_scalar("SELECT repo_name FROM visible_plan_nodes($2) WHERE id = $1")
            .bind(sup_id)
            .bind(crate::tenant::current())
            .fetch_optional(&mut **tx)
            .await?;
    let sup_repo =
        sup_repo.ok_or_else(|| anyhow::anyhow!("superseding node not found: {sup_id}"))?;
    anyhow::ensure!(
        sup_repo == repo_name,
        "superseding node must belong to the same repository"
    );
    Ok(Some(sup_id))
}

pub async fn move_node(
    pool: &Pool,
    node_id: Uuid,
    input: MoveNodeInput,
    actor: &PlanActor,
) -> anyhow::Result<PlanNodeView> {
    validate_actor(actor)?;
    let mut tx = pool.begin().await?;
    move_node_in_tx(&mut tx, node_id, input, actor).await?;
    tx.commit().await?;
    get_node(pool, node_id).await
}

pub(crate) async fn move_node_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    node_id: Uuid,
    input: MoveNodeInput,
    actor: &PlanActor,
) -> anyhow::Result<()> {
    anyhow::ensure!(
        !(input.to_root && input.parent_id.is_some()),
        "cannot specify both parent_id and to_root"
    );
    anyhow::ensure!(
        !(input.to_start && input.after_sibling_id.is_some()),
        "cannot specify both after_sibling_id and to_start"
    );

    let current = lock_visible_node(tx, node_id).await?;
    if let Some(expected) = input.revision {
        if expected != current.revision {
            return Err(RevisionConflict {
                node_id,
                expected,
                current: current.revision,
            }
            .into());
        }
    }

    let new_parent_id = if input.to_root {
        None
    } else if let Some(pid) = input.parent_id {
        Some(pid)
    } else {
        current.parent_id
    };

    if let Some(target_parent_id) = new_parent_id {
        validate_move_target(tx, node_id, &current.repo_name, target_parent_id).await?;
    }

    let scope = crate::tenant::current();
    let mut siblings =
        lock_siblings_excluding(tx, &current.repo_name, new_parent_id, node_id, &scope).await?;
    let insert_idx = compute_insert_index(
        node_id,
        &siblings,
        &input,
        new_parent_id == current.parent_id,
        current.position,
    )?;

    siblings.insert(insert_idx, node_id);
    let new_position = (insert_idx + 1) as i32;

    let new_revision: i64 = sqlx::query_scalar(
        "UPDATE plan_nodes \
            SET parent_id = $2, \
                position = $3, \
                revision = revision + 1, \
                updated_at = NOW() \
          WHERE id = $1 \
          RETURNING revision",
    )
    .bind(node_id)
    .bind(new_parent_id)
    .bind(new_position)
    .fetch_one(&mut **tx)
    .await?;

    write_sibling_positions(tx, &siblings, Some(node_id)).await?;

    if new_parent_id != current.parent_id {
        let old_siblings: Vec<Uuid> = sqlx::query_scalar(
            "SELECT id FROM plan_nodes \
              WHERE repo_name = $1 \
                AND parent_id IS NOT DISTINCT FROM $2 \
                AND owner_visible(owner_id, $3) \
              ORDER BY position ASC, created_at ASC, id ASC \
              FOR UPDATE",
        )
        .bind(&current.repo_name)
        .bind(current.parent_id)
        .bind(&scope)
        .fetch_all(&mut **tx)
        .await?;
        write_sibling_positions(tx, &old_siblings, None).await?;
    }

    let note = clean_note(input.note.as_deref())?;
    insert_event(
        tx,
        node_id,
        "node_moved",
        actor,
        None,
        None,
        note.as_deref(),
        None,
        None,
        Some(new_revision),
        Some(json!({
            "from_parent_id": current.parent_id,
            "to_parent_id": new_parent_id,
            "from_position": current.position,
            "to_position": new_position,
        })),
    )
    .await?;

    Ok(())
}

async fn validate_move_target(
    tx: &mut Transaction<'_, Postgres>,
    node_id: Uuid,
    repo_name: &str,
    target_parent_id: Uuid,
) -> anyhow::Result<()> {
    anyhow::ensure!(
        target_parent_id != node_id,
        "cannot move a node under itself"
    );
    let parent = lock_visible_node(tx, target_parent_id).await?;
    anyhow::ensure!(
        parent.repo_name == repo_name,
        "target parent {target_parent_id} belongs to a different repository"
    );
    anyhow::ensure!(
        parent.state != "canceled",
        "cannot move a node under canceled parent {target_parent_id}"
    );

    if NodeKind::parse(&parent.kind)? == NodeKind::Task {
        let has_capability_in_subtree: bool = sqlx::query_scalar(
            "WITH RECURSIVE sub AS ( \
                 SELECT id, kind, ARRAY[id] AS path \
                   FROM plan_nodes WHERE id = $1 \
                 UNION ALL \
                 SELECT c.id, c.kind, s.path || c.id \
                   FROM sub s JOIN plan_nodes c ON c.parent_id = s.id \
                  WHERE NOT (c.id = ANY(s.path)) \
             ) \
             SELECT EXISTS(SELECT 1 FROM sub WHERE kind = 'capability')",
        )
        .bind(node_id)
        .fetch_one(&mut **tx)
        .await?;
        anyhow::ensure!(
            !has_capability_in_subtree,
            "a capability cannot be nested under a task"
        );
    }

    // Cycle check via recursive CTE: walk ancestors of target_parent_id.
    let creates_cycle: bool = sqlx::query_scalar(
        "WITH RECURSIVE anc AS ( \
             SELECT id, parent_id, ARRAY[id] AS path \
               FROM plan_nodes WHERE id = $1 \
             UNION ALL \
             SELECT p.id, p.parent_id, a.path || p.id \
               FROM anc a JOIN plan_nodes p ON p.id = a.parent_id \
              WHERE NOT (p.id = ANY(a.path)) \
         ) \
         SELECT EXISTS(SELECT 1 FROM anc WHERE id = $2)",
    )
    .bind(target_parent_id)
    .bind(node_id)
    .fetch_one(&mut **tx)
    .await?;
    anyhow::ensure!(
        !creates_cycle,
        "cannot move node {node_id} under its own descendant {target_parent_id}"
    );
    Ok(())
}

async fn lock_siblings_excluding(
    tx: &mut Transaction<'_, Postgres>,
    repo_name: &str,
    parent_id: Option<Uuid>,
    exclude_id: Uuid,
    scope: &str,
) -> sqlx::Result<Vec<Uuid>> {
    sqlx::query_scalar(
        "SELECT id FROM plan_nodes \
          WHERE repo_name = $1 \
            AND parent_id IS NOT DISTINCT FROM $2 \
            AND id <> $3 \
            AND owner_visible(owner_id, $4) \
          ORDER BY position ASC, created_at ASC, id ASC \
          FOR UPDATE",
    )
    .bind(repo_name)
    .bind(parent_id)
    .bind(exclude_id)
    .bind(scope)
    .fetch_all(&mut **tx)
    .await
}

fn compute_insert_index(
    node_id: Uuid,
    siblings: &[Uuid],
    input: &MoveNodeInput,
    same_parent: bool,
    current_position: i32,
) -> anyhow::Result<usize> {
    if input.to_start {
        Ok(0)
    } else if let Some(after_id) = input.after_sibling_id {
        anyhow::ensure!(after_id != node_id, "cannot place a node after itself");
        let pos = siblings
            .iter()
            .position(|id| *id == after_id)
            .ok_or_else(|| {
                anyhow::anyhow!("sibling {after_id} was not found under the target parent")
            })?;
        Ok(pos + 1)
    } else if same_parent {
        // Keep current relative slot clamped to siblings length.
        Ok(((current_position - 1).max(0) as usize).min(siblings.len()))
    } else {
        Ok(siblings.len())
    }
}

async fn write_sibling_positions(
    tx: &mut Transaction<'_, Postgres>,
    siblings: &[Uuid],
    skip_id: Option<Uuid>,
) -> sqlx::Result<()> {
    for (idx, sibling_id) in siblings.iter().enumerate() {
        if skip_id == Some(*sibling_id) {
            continue;
        }
        let pos = (idx + 1) as i32;
        sqlx::query("UPDATE plan_nodes SET position = $2 WHERE id = $1 AND position <> $2")
            .bind(sibling_id)
            .bind(pos)
            .execute(&mut **tx)
            .await?;
    }
    Ok(())
}
