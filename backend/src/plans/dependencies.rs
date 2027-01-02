use serde_json::json;
use sqlx::{PgConnection, Postgres, Transaction};
use uuid::Uuid;

use super::model::{NodeKind, NodeState, PlanActor, PlanDependencyView, PlanNodeView};
use super::{bump_node_revision, insert_event, lock_visible_node, nodes, validate_actor};
use crate::db::Pool;

#[derive(sqlx::FromRow)]
struct DependencyRow {
    node_id: Uuid,
    kind: String,
    title: String,
    state: String,
}

pub async fn add_dependency(
    pool: &Pool,
    node_id: Uuid,
    depends_on_id: Uuid,
    actor: &PlanActor,
) -> anyhow::Result<PlanNodeView> {
    validate_actor(actor)?;
    let mut tx = pool.begin().await?;
    add_dependency_in_tx(&mut tx, node_id, depends_on_id, actor).await?;
    tx.commit().await?;
    nodes::get_node(pool, node_id).await
}

pub(crate) async fn add_dependency_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    node_id: Uuid,
    depends_on_id: Uuid,
    actor: &PlanActor,
) -> anyhow::Result<()> {
    anyhow::ensure!(node_id != depends_on_id, "a node cannot depend on itself");

    // Lock in deterministic UUID order to prevent deadlocks under concurrent edits.
    let (first_id, second_id) = if node_id < depends_on_id {
        (node_id, depends_on_id)
    } else {
        (depends_on_id, node_id)
    };
    let first = lock_visible_node(tx, first_id).await?;
    let second = lock_visible_node(tx, second_id).await?;
    anyhow::ensure!(
        first.repo_name == second.repo_name,
        "dependencies must stay within the same repository"
    );

    // Cycle check: if `depends_on_id` already transitively depends on `node_id`,
    // adding `node_id -> depends_on_id` would form a cycle.
    let creates_cycle: bool = sqlx::query_scalar(
        "WITH RECURSIVE reach AS ( \
             SELECT depends_on_id AS id, ARRAY[$1::uuid, depends_on_id] AS path \
               FROM plan_dependencies \
              WHERE node_id = $1 \
             UNION ALL \
             SELECT d.depends_on_id, r.path || d.depends_on_id \
               FROM reach r \
               JOIN plan_dependencies d ON d.node_id = r.id \
              WHERE NOT (d.depends_on_id = ANY(r.path)) \
         ) \
         SELECT EXISTS(SELECT 1 FROM reach WHERE id = $2)",
    )
    .bind(depends_on_id)
    .bind(node_id)
    .fetch_one(&mut **tx)
    .await?;
    anyhow::ensure!(
        !creates_cycle,
        "adding dependency {node_id} -> {depends_on_id} would create a dependency cycle"
    );

    let inserted = sqlx::query(
        "INSERT INTO plan_dependencies (node_id, depends_on_id, created_at) \
         VALUES ($1, $2, NOW()) \
         ON CONFLICT (node_id, depends_on_id) DO NOTHING",
    )
    .bind(node_id)
    .bind(depends_on_id)
    .execute(&mut **tx)
    .await?;

    if inserted.rows_affected() > 0 {
        let rev = bump_node_revision(tx, node_id).await?;
        insert_event(
            tx,
            node_id,
            "dependency_added",
            actor,
            None,
            None,
            None,
            None,
            None,
            Some(rev),
            Some(json!({ "depends_on_id": depends_on_id })),
        )
        .await?;
    }
    Ok(())
}

pub async fn remove_dependency(
    pool: &Pool,
    node_id: Uuid,
    depends_on_id: Uuid,
    actor: &PlanActor,
) -> anyhow::Result<PlanNodeView> {
    validate_actor(actor)?;
    let mut tx = pool.begin().await?;
    remove_dependency_in_tx(&mut tx, node_id, depends_on_id, actor).await?;
    tx.commit().await?;
    nodes::get_node(pool, node_id).await
}

pub(crate) async fn remove_dependency_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    node_id: Uuid,
    depends_on_id: Uuid,
    actor: &PlanActor,
) -> anyhow::Result<()> {
    let _node = lock_visible_node(tx, node_id).await?;
    let deleted =
        sqlx::query("DELETE FROM plan_dependencies WHERE node_id = $1 AND depends_on_id = $2")
            .bind(node_id)
            .bind(depends_on_id)
            .execute(&mut **tx)
            .await?;

    if deleted.rows_affected() > 0 {
        let rev = bump_node_revision(tx, node_id).await?;
        insert_event(
            tx,
            node_id,
            "dependency_removed",
            actor,
            None,
            None,
            None,
            None,
            None,
            Some(rev),
            Some(json!({ "depends_on_id": depends_on_id })),
        )
        .await?;
    }
    Ok(())
}

pub(crate) async fn load_dependencies(
    connection: &mut PgConnection,
    node_id: Uuid,
) -> anyhow::Result<Vec<PlanDependencyView>> {
    let rows: Vec<DependencyRow> = sqlx::query_as(
        "SELECT dep.id AS node_id, dep.kind, dep.title, dep.state \
           FROM plan_dependencies d \
           JOIN visible_plan_nodes($2) dep ON dep.id = d.depends_on_id \
          WHERE d.node_id = $1 \
          ORDER BY d.created_at, dep.id",
    )
    .bind(node_id)
    .bind(crate::tenant::current())
    .fetch_all(connection)
    .await?;
    rows.into_iter()
        .map(|r| {
            Ok(PlanDependencyView {
                node_id: r.node_id,
                kind: NodeKind::parse(&r.kind)?,
                title: r.title,
                state: NodeState::parse(&r.state)?,
            })
        })
        .collect()
}

pub(crate) async fn load_dependents(
    connection: &mut PgConnection,
    node_id: Uuid,
) -> anyhow::Result<Vec<PlanDependencyView>> {
    let rows: Vec<DependencyRow> = sqlx::query_as(
        "SELECT src.id AS node_id, src.kind, src.title, src.state \
           FROM plan_dependencies d \
           JOIN visible_plan_nodes($2) src ON src.id = d.node_id \
          WHERE d.depends_on_id = $1 \
          ORDER BY d.created_at, src.id",
    )
    .bind(node_id)
    .bind(crate::tenant::current())
    .fetch_all(connection)
    .await?;
    rows.into_iter()
        .map(|r| {
            Ok(PlanDependencyView {
                node_id: r.node_id,
                kind: NodeKind::parse(&r.kind)?,
                title: r.title,
                state: NodeState::parse(&r.state)?,
            })
        })
        .collect()
}
