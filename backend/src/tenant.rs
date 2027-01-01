//! Tenant selection is request-local. SQL receives an ordinary bind parameter,
//! so pooled connections never carry tenant state between requests.
use crate::db::Pool;
use anyhow::{ensure, Context};
use uuid::Uuid;

tokio::task_local! {pub(crate) static SCOPE: String;}
pub const HEADER: &str = "x-sulion-tenant";
pub fn current() -> String {
    SCOPE
        .try_with(Clone::clone)
        .unwrap_or_else(|_| "personal".into())
}
pub fn selected() -> Option<String> {
    SCOPE.try_with(Clone::clone).ok()
}

pub(crate) async fn reserve<'e>(
    db: impl sqlx::PgExecutor<'e>,
    id: Uuid,
    tenant: &str,
) -> anyhow::Result<()> {
    sqlx::query("INSERT INTO session_owners(id, tenant_id) VALUES ($1, $2)")
        .bind(id)
        .bind(tenant)
        .execute(db)
        .await?;
    Ok(())
}

pub async fn resolve(
    pool: &Pool,
    pty: Option<Uuid>,
    agent: Option<Uuid>,
    requested: Option<&str>,
) -> anyhow::Result<String> {
    if let Some(scope) = requested {
        ensure!(
            scope == "*"
                || sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT FROM tenants WHERE id=$1)")
                    .bind(scope)
                    .fetch_one(pool)
                    .await?,
            "unknown tenant"
        );
        return Ok(scope.into());
    }
    if pty.is_none() && agent.is_none() {
        return Ok("personal".into());
    }
    sqlx::query_scalar("SELECT tenant_id FROM session_owners WHERE id=COALESCE($1,(SELECT owner_id FROM claude_sessions WHERE session_uuid=$2))")
        .bind(pty).bind(agent).fetch_optional(pool).await?.context("session has no tenant owner")
}

pub fn take_scope(args: &mut Vec<String>) -> anyhow::Result<Option<String>> {
    let mut selected = None;
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--" {
            break;
        }
        if !matches!(args[i].as_str(), "--tenant" | "--all-tenants") {
            i += 1;
            continue;
        }
        ensure!(
            selected.is_none(),
            "select a single tenant or --all-tenants"
        );
        let name = if args.remove(i) == "--tenant" {
            ensure!(
                i < args.len()
                    && !args[i].starts_with('-')
                    && !args[i].is_empty()
                    && args[i] != "*",
                "--tenant needs a name"
            );
            args.remove(i)
        } else {
            "*".into()
        };
        selected = Some(name);
    }
    Ok(selected)
}

pub(crate) async fn control_scope(
    pool: &Pool,
    msg: &crate::correlate::ControlMsg,
) -> anyhow::Result<String> {
    use crate::correlate::ControlRequest;
    let own = resolve(pool, Some(msg.pty_id), None, None).await?;
    let scope = if let Some(requested) = msg.tenant.as_deref().filter(|s| *s != own) {
        use ControlRequest::*;
        match &msg.control {
            PlanTree { .. }
            | PlanShow { .. }
            | PlanCurrent
            | PlanReady { .. }
            | PlanQuestions { .. }
            | PlanHistory { .. }
            | PlanLookup { .. }
            | PlanDiagramList
            | PlanWorkers { .. }
            | PlanWorkerStatus { .. }
            | ArchiveList { .. }
            | ArchiveStatus
            | Message(crate::message::Request::List { .. })
            | Brain(_) => {}
            _ => anyhow::bail!("tenant overrides are for reads only"),
        }
        resolve(pool, Some(msg.pty_id), None, Some(requested)).await?
    } else {
        own
    };
    Ok(scope)
}
