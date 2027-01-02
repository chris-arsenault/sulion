//! Control-plane entry point for finite sessions. Only the controller constructs
//! this launch variant. The public create-session request cannot select it.
use crate::{
    db::Pool,
    node_protocol::NodeRequestKind,
    node_runtime::{SessionCreateRequest, SessionLaunch},
    AppState,
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use uuid::Uuid;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Job {
    pub role: String,
    pub system: String,
    pub prompt: String,
}

pub fn start(state: Arc<AppState>) {
    if cfg!(feature = "integration-tests") || crate::e2e::fixtures_enabled() {
        return;
    }
    crate::brain::cognition::start(state.clone());
    crate::maintenance::scheduler::start(state.clone());
    crate::session_topics::start(state);
}

pub(crate) async fn register(pool: &Pool, job_id: i64, kind: &str) -> anyhow::Result<Uuid> {
    let id = Uuid::new_v4();
    let mut tx = pool.begin().await?;
    crate::tenant::reserve(&mut *tx, id, "sulion").await?;
    sqlx::query(
        "INSERT INTO claude_sessions(session_uuid,agent,owner_id) VALUES ($1,'claude-code',$1)",
    )
    .bind(id)
    .execute(&mut *tx)
    .await?;
    sqlx::query("INSERT INTO brain_cognition_sessions(session_uuid,job_id,kind) VALUES ($1,$2,$3)")
        .bind(id)
        .bind(job_id)
        .bind(kind)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(id)
}

pub(crate) async fn launch(
    state: &AppState,
    id: Uuid,
    repo: Option<&str>,
    prepared: Option<(Uuid, Uuid)>,
    job: Job,
) -> anyhow::Result<String> {
    let (node, workspace) = match prepared {
        Some((node, workspace)) => (node, Some(workspace)),
        None => (state.node_control.first_available_node().await?, None),
    };
    if job.role == "topics" {
        crate::tenant::reserve(&state.pool, id, "sulion").await?;
    }
    let request = SessionCreateRequest {
        session_id: id,
        allocated_workspace_id: Uuid::new_v4(),
        existing_workspace_id: workspace,
        repo: repo.unwrap_or_default().to_owned(),
        working_dir: None,
        workspace_mode: "isolated".into(),
        cols: 120,
        rows: 32,
        launch: SessionLaunch::Background { job: Box::new(job) },
        meta_repo: None,
        additional_repos: vec![],
        plan_node_id: None,
        spawned_by_pty_id: None,
    };
    let output = state
        .node_control
        .request(
            node,
            NodeRequestKind::SessionCreate,
            serde_json::to_value(request)?,
        )
        .await?;
    Ok(serde_json::from_value(output)?)
}
