use uuid::Uuid;

use crate::db::Pool;

/// Atomic plan-node worker claim performed before spawning the worker's shell.
#[derive(Debug, Clone)]
pub(crate) struct PlanWorkerClaim {
    pub node_id: Uuid,
    pub workspace_id: Uuid,
    pub role: Option<String>,
}

pub(super) async fn claim_for_worker(
    pool: &Pool,
    session_id: Uuid,
    claim: PlanWorkerClaim,
) -> anyhow::Result<Uuid> {
    let tenant: String = sqlx::query_scalar("SELECT tenant_id FROM session_owners WHERE id = $1")
        .bind(session_id)
        .fetch_optional(pool)
        .await?
        .unwrap_or_else(|| "personal".to_string());
    let actor = crate::plans::PlanActor {
        kind: "agent".to_string(),
        pty_session_id: Some(session_id),
        agent_session_uuid: None,
    };
    crate::tenant::SCOPE
        .scope(
            tenant,
            crate::plans::claim_node_for_worker(
                pool,
                claim.node_id,
                session_id,
                claim.workspace_id,
                claim.role.as_deref(),
                &actor,
            ),
        )
        .await?;
    Ok(claim.node_id)
}

pub(super) async fn rollback_worker_claim(pool: &Pool, node_id: Uuid) {
    let _ = sqlx::query(
        "UPDATE plan_nodes SET state = 'ready', updated_at = NOW() \
          WHERE id = $1 AND state = 'in_progress'",
    )
    .bind(node_id)
    .execute(pool)
    .await;
}

pub(super) async fn detach_plan_attachments(pool: &Pool, session_id: Uuid) {
    let _ = sqlx::query(
        "UPDATE plan_attachments SET detached_at = NOW() \
          WHERE pty_session_id = $1 AND detached_at IS NULL",
    )
    .bind(session_id)
    .execute(pool)
    .await;
}
