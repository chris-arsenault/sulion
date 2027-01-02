use serde_json::json;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::model::{NodeKind, NodeState, PlanActor, PlanNodeView};
use super::{
    bump_node_revision, insert_event, lock_visible_node, nodes, validate_actor,
    validate_optional_role,
};
use crate::db::Pool;

/// Interactive focus attachment (`claimed = FALSE`).
/// Never steals or clears another PTY's `claimed = TRUE` worker attachment.
pub async fn attach(
    pool: &Pool,
    node_id: Uuid,
    pty_session_id: Uuid,
    actor: &PlanActor,
) -> anyhow::Result<PlanNodeView> {
    validate_actor(actor)?;
    let mut tx = pool.begin().await?;
    attach_in_tx(&mut tx, node_id, pty_session_id, actor, true).await?;
    tx.commit().await?;
    nodes::get_node(pool, node_id).await
}

pub(crate) async fn attach_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    node_id: Uuid,
    pty_session_id: Uuid,
    actor: &PlanActor,
    bump: bool,
) -> anyhow::Result<()> {
    let node = lock_visible_node(tx, node_id).await?;
    let (pty_repo, current_session, pty_workspace): (String, Option<Uuid>, Option<Uuid>) =
        sqlx::query_as(
            "SELECT repo, current_session_uuid, workspace_id \
               FROM pty_sessions \
              WHERE id = $1 AND state = 'live'",
        )
        .bind(pty_session_id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(|| anyhow::anyhow!("live PTY session not found: {pty_session_id}"))?;
    anyhow::ensure!(
        pty_repo == node.repo_name,
        "cannot attach PTY from repo {pty_repo} to node in repo {}",
        node.repo_name
    );

    let existing: Option<(Uuid, bool)> = sqlx::query_as(
        "SELECT node_id, claimed \
           FROM plan_attachments \
          WHERE pty_session_id = $1 AND detached_at IS NULL",
    )
    .bind(pty_session_id)
    .fetch_optional(&mut **tx)
    .await?;

    if let Some((old_node_id, old_claimed)) = existing {
        if old_node_id == node_id {
            return Ok(());
        }
        anyhow::ensure!(
            !old_claimed,
            "this PTY holds a claimed worker attachment on node {old_node_id}; detach or finish it first"
        );
        sqlx::query(
            "UPDATE plan_attachments SET detached_at = NOW() \
              WHERE pty_session_id = $1 AND detached_at IS NULL AND claimed = FALSE",
        )
        .bind(pty_session_id)
        .execute(&mut **tx)
        .await?;
        let old_rev = bump_node_revision(tx, old_node_id).await?;
        insert_event(
            tx,
            old_node_id,
            "node_detached",
            actor,
            None,
            None,
            Some(&format!("PTY {pty_session_id} attached to another node")),
            None,
            None,
            Some(old_rev),
            None,
        )
        .await?;
    }

    sqlx::query(
        "INSERT INTO plan_attachments \
             (id, node_id, pty_session_id, agent_session_uuid, workspace_id, claimed, attached_at) \
         VALUES ($1, $2, $3, $4, $5, FALSE, NOW())",
    )
    .bind(Uuid::new_v4())
    .bind(node_id)
    .bind(pty_session_id)
    .bind(current_session)
    .bind(pty_workspace)
    .execute(&mut **tx)
    .await?;

    let rev = if bump {
        Some(bump_node_revision(tx, node_id).await?)
    } else {
        None
    };
    insert_event(
        tx,
        node_id,
        "node_attached",
        actor,
        None,
        None,
        Some(&format!("PTY {pty_session_id}")),
        None,
        None,
        rev,
        None,
    )
    .await?;
    Ok(())
}

pub async fn detach(
    pool: &Pool,
    node_id: Option<Uuid>,
    pty_session_id: Uuid,
    actor: &PlanActor,
) -> anyhow::Result<PlanNodeView> {
    validate_actor(actor)?;
    let mut tx = pool.begin().await?;
    let target_node_id: Uuid = match node_id {
        Some(id) => {
            let _ = lock_visible_node(&mut tx, id).await?;
            id
        }
        None => sqlx::query_scalar(
            "SELECT a.node_id \
               FROM plan_attachments a \
               JOIN visible_plan_nodes($2) n ON n.id = a.node_id \
              WHERE a.pty_session_id = $1 AND a.detached_at IS NULL",
        )
        .bind(pty_session_id)
        .bind(crate::tenant::current())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| anyhow::anyhow!("no plan node is attached to this PTY"))?,
    };

    let result = sqlx::query(
        "UPDATE plan_attachments SET detached_at = NOW() \
          WHERE node_id = $1 AND pty_session_id = $2 AND detached_at IS NULL",
    )
    .bind(target_node_id)
    .bind(pty_session_id)
    .execute(&mut *tx)
    .await?;

    if result.rows_affected() > 0 {
        let rev = bump_node_revision(&mut tx, target_node_id).await?;
        insert_event(
            &mut tx,
            target_node_id,
            "node_detached",
            actor,
            None,
            None,
            Some(&format!("PTY {pty_session_id}")),
            None,
            None,
            Some(rev),
            None,
        )
        .await?;
    }
    tx.commit().await?;
    nodes::get_node(pool, target_node_id).await
}

pub async fn current_node_for_pty(
    pool: &Pool,
    pty_session_id: Uuid,
) -> anyhow::Result<PlanNodeView> {
    let node_id: Uuid = sqlx::query_scalar(
        "SELECT a.node_id \
           FROM plan_attachments a \
           JOIN visible_plan_nodes($2) n ON n.id = a.node_id \
          WHERE a.pty_session_id = $1 AND a.detached_at IS NULL",
    )
    .bind(pty_session_id)
    .bind(crate::tenant::current())
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| anyhow::anyhow!("no plan node is attached to this PTY"))?;
    nodes::get_node(pool, node_id).await
}

pub async fn resolve_node_id(
    pool: &Pool,
    pty_session_id: Uuid,
    requested: Option<Uuid>,
    repo_name: &str,
) -> anyhow::Result<Uuid> {
    let id = match requested {
        Some(id) => id,
        None => sqlx::query_scalar(
            "SELECT a.node_id \
               FROM plan_attachments a \
               JOIN visible_plan_nodes($2) n ON n.id = a.node_id \
              WHERE a.pty_session_id = $1 AND a.detached_at IS NULL",
        )
        .bind(pty_session_id)
        .bind(crate::tenant::current())
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| anyhow::anyhow!("no plan node is attached to this PTY"))?,
    };
    let belongs_to_repo: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM visible_plan_nodes($3) WHERE id = $1 AND repo_name = $2)",
    )
    .bind(id)
    .bind(repo_name)
    .bind(crate::tenant::current())
    .fetch_one(pool)
    .await?;
    anyhow::ensure!(belongs_to_repo, "plan node not found in current repo: {id}");
    Ok(id)
}

/// Transactional worker claim used by Milestone 3 dispatch.
/// Verifies the node is a dispatchable leaf, marks it `in_progress`,
/// creates the `claimed = TRUE` attachment bound to `workspace_id`, and records the event.
pub async fn claim_node_for_worker(
    pool: &Pool,
    node_id: Uuid,
    pty_session_id: Uuid,
    workspace_id: Uuid,
    role: Option<&str>,
    actor: &PlanActor,
) -> anyhow::Result<PlanNodeView> {
    validate_actor(actor)?;
    let role = validate_optional_role(role)?;

    let mut tx = pool.begin().await?;
    let node = lock_visible_node(&mut tx, node_id).await?;
    ensure_claimable_for_worker(&mut tx, node_id, &node.kind, &node.state).await?;

    let new_revision: i64 = sqlx::query_scalar(
        "UPDATE plan_nodes \
            SET state = 'in_progress', \
                started_at = COALESCE(started_at, NOW()), \
                assigned_role = COALESCE($2, assigned_role), \
                revision = revision + 1, \
                updated_at = NOW() \
          WHERE id = $1 \
          RETURNING revision",
    )
    .bind(node_id)
    .bind(role.as_deref())
    .fetch_one(&mut *tx)
    .await?;

    let worker_session_uuid: Option<Uuid> =
        sqlx::query_scalar("SELECT current_session_uuid FROM pty_sessions WHERE id = $1")
            .bind(pty_session_id)
            .fetch_optional(&mut *tx)
            .await?
            .flatten();

    sqlx::query(
        "INSERT INTO plan_attachments \
             (id, node_id, pty_session_id, agent_session_uuid, workspace_id, claimed, attached_at) \
         VALUES ($1, $2, $3, $4, $5, TRUE, NOW())",
    )
    .bind(Uuid::new_v4())
    .bind(node_id)
    .bind(pty_session_id)
    .bind(worker_session_uuid)
    .bind(workspace_id)
    .execute(&mut *tx)
    .await?;

    insert_event(
        &mut tx,
        node_id,
        "worker_claimed",
        actor,
        Some("ready"),
        Some("in_progress"),
        Some(&format!("PTY {pty_session_id} claimed node")),
        None,
        None,
        Some(new_revision),
        Some(json!({
            "pty_session_id": pty_session_id,
            "workspace_id": workspace_id,
            "role": role,
        })),
    )
    .await?;

    tx.commit().await?;
    nodes::get_node(pool, node_id).await
}

async fn ensure_claimable_for_worker(
    tx: &mut Transaction<'_, Postgres>,
    node_id: Uuid,
    raw_kind: &str,
    raw_state: &str,
) -> anyhow::Result<()> {
    let kind = NodeKind::parse(raw_kind)?;
    anyhow::ensure!(
        kind == NodeKind::Task,
        "capability node {node_id} cannot be dispatched; create a task slice under it"
    );
    let state = NodeState::parse(raw_state)?;
    anyhow::ensure!(
        state == NodeState::Ready,
        "node {} must be in 'ready' state to dispatch (currently '{}')",
        node_id,
        state
    );

    let has_active_children: bool = sqlx::query_scalar(
        "SELECT EXISTS( \
             SELECT 1 FROM plan_nodes WHERE parent_id = $1 AND state <> 'canceled' \
         )",
    )
    .bind(node_id)
    .fetch_one(&mut **tx)
    .await?;
    anyhow::ensure!(
        !has_active_children,
        "only leaf nodes can be dispatched; node {node_id} has active children"
    );

    let already_claimed: bool = sqlx::query_scalar(
        "SELECT EXISTS( \
             SELECT 1 FROM plan_attachments \
              WHERE node_id = $1 AND detached_at IS NULL AND claimed = TRUE \
         )",
    )
    .bind(node_id)
    .fetch_one(&mut **tx)
    .await?;
    anyhow::ensure!(
        !already_claimed,
        "node {node_id} is already claimed by an active worker"
    );

    let unfinished_dep: Option<(Uuid, String, String)> = sqlx::query_as(
        "SELECT dep.id, dep.title, dep.state \
           FROM plan_dependencies d \
           JOIN plan_nodes dep ON dep.id = d.depends_on_id \
          WHERE d.node_id = $1 AND dep.state <> 'done' \
          LIMIT 1",
    )
    .bind(node_id)
    .fetch_optional(&mut **tx)
    .await?;
    if let Some((dep_id, dep_title, dep_state)) = unfinished_dep {
        anyhow::bail!(
            "node {node_id} is waiting on unfinished dependency '{dep_title}' ({dep_id}, state={dep_state})"
        );
    }

    let blocking_question: Option<(Uuid, String)> = sqlx::query_as(
        "WITH RECURSIVE anc AS ( \
             SELECT id, parent_id, ARRAY[id] AS path FROM plan_nodes WHERE id = $1 \
             UNION ALL \
             SELECT p.id, p.parent_id, a.path || p.id \
               FROM anc a JOIN plan_nodes p ON p.id = a.parent_id \
              WHERE NOT (p.id = ANY(a.path)) \
         ) \
         SELECT e.id, e.text \
           FROM anc \
           JOIN plan_entries e ON e.node_id = anc.id \
          WHERE e.kind = 'question' \
            AND e.blocking = TRUE \
            AND e.retired_at IS NULL \
            AND e.answer_entry_id IS NULL \
          LIMIT 1",
    )
    .bind(node_id)
    .fetch_optional(&mut **tx)
    .await?;
    if let Some((q_id, q_text)) = blocking_question {
        anyhow::bail!("node {node_id} is blocked by open question {q_id}: {q_text}");
    }

    let canceled_ancestor: bool = sqlx::query_scalar(
        "WITH RECURSIVE anc AS ( \
             SELECT id, parent_id, state, ARRAY[id] AS path FROM plan_nodes WHERE id = $1 \
             UNION ALL \
             SELECT p.id, p.parent_id, p.state, a.path || p.id \
               FROM anc a JOIN plan_nodes p ON p.id = a.parent_id \
              WHERE NOT (p.id = ANY(a.path)) \
         ) \
         SELECT EXISTS(SELECT 1 FROM anc WHERE state = 'canceled')",
    )
    .bind(node_id)
    .fetch_one(&mut **tx)
    .await?;
    anyhow::ensure!(
        !canceled_ancestor,
        "node {node_id} sits under a canceled ancestor and cannot be dispatched"
    );

    Ok(())
}
