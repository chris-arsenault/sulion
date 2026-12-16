//! The existing local control channel binds each request to an operator PTY
//! (enrolment), a member or a live run. A tenant name alone confers no access.
use crate::{db, plans};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use uuid::Uuid;

/// Register the transcript before launch. The job and its tools keep the
/// caller's scope, so reflection can still read and update personal memories.
pub(crate) async fn register_bot_session(pool: &db::Pool, job_id: i64, kind: &str) -> Result<Uuid> {
    Ok(sqlx::query_scalar(
        "WITH bot AS (
             INSERT INTO public.claude_sessions (session_uuid, agent, tenant_id)
             VALUES (gen_random_uuid(), 'claude-code', 'sulion')
             RETURNING session_uuid
         )
         INSERT INTO public.brain_cognition_sessions (session_uuid, job_id, kind)
         SELECT session_uuid, $1, $2 FROM bot
         RETURNING session_uuid",
    )
    .bind(job_id)
    .bind(kind)
    .fetch_one(pool)
    .await?)
}

fn text<'a>(v: &'a Value, k: &str) -> Result<&'a str> {
    v[k].as_str().with_context(|| format!("missing {k}"))
}
fn id(v: &Value, k: &str) -> Result<Uuid> {
    Ok(text(v, k)?.parse()?)
}

pub async fn dispatch(source: &db::Pool, caller: Uuid, v: Value) -> Result<Value> {
    let op = text(&v, "op")?;
    if op == "create" {
        plans::PlanActor::for_pty(source, caller).await?;
        let tenant = text(&v, "tenant")?;
        ensure!(tenant != "personal", "reserved tenant");
        let mut tx = source.begin().await?;
        sqlx::query("INSERT INTO public.tenants(id) VALUES ($1)")
            .bind(tenant)
            .execute(&mut *tx)
            .await?;
        let owner: Uuid = sqlx::query_scalar(
            "INSERT INTO public.tenant_members(tenant_id,member,controller)
             VALUES($1,'operator',true) RETURNING identity",
        )
        .bind(tenant)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        return Ok(json!({"identity":owner}));
    }
    let (tenant, member, controller): (String, String, bool) = sqlx::query_as(
        "SELECT tenant_id, member, controller FROM public.tenant_members WHERE identity=$1
         UNION ALL
         SELECT tenant_id, member, false FROM public.tenant_runs WHERE id=$1 AND ended_at IS NULL",
    )
    .bind(caller)
    .fetch_optional(source)
    .await?
    .context("unregistered tenant caller")?;

    // The plan API takes a pool. All other requests reuse one connection.
    let plan_pool = || db::scoped(source, &tenant);
    let actor = plans::PlanActor {
        kind: "agent".into(),
        pty_session_id: None,
        agent_session_uuid: None,
    };
    match op {
        "who" => return Ok(json!({"tenant":tenant,"member":member,"controller":controller})),
        "plans" => {
            return Ok(json!(
                plans::list_open_summaries(&plan_pool().await?).await?
            ))
        }
        "plan" => return Ok(json!(plans::get(&plan_pool().await?, id(&v, "id")?).await?)),
        "createPlan" => {
            let mut input: plans::CreatePlanInput = serde_json::from_value(v["plan"].clone())?;
            input.attach_current_pty = false;
            return Ok(json!(
                plans::create(&plan_pool().await?, input, &actor).await?
            ));
        }
        "phase" => {
            let changes = serde_json::from_value(v["changes"].clone())?;
            let phase = plans::update_phase(
                &plan_pool().await?,
                id(&v, "id")?,
                id(&v, "phase")?,
                changes,
                &actor,
                false,
            )
            .await?;
            return Ok(json!(phase));
        }
        _ => {}
    }

    // The tenant setting expires on commit or rollback, before connection reuse.
    let mut tx = source.begin().await?;
    sqlx::query("SELECT set_config('sulion.tenant',$1,true)")
        .bind(&tenant)
        .execute(&mut *tx)
        .await?;
    let response = match op {
        "add" if controller => {
            let name = text(&v, "member")?;
            ensure!(name != "operator", "reserved name");
            let key: Uuid = sqlx::query_scalar(
                "INSERT INTO sulion_scope.tenant_members (tenant_id,member) VALUES($1,$2)
                 ON CONFLICT(tenant_id,member) DO UPDATE SET member=excluded.member RETURNING identity",
            )
            .bind(&tenant)
            .bind(name)
            .fetch_one(&mut *tx)
            .await?;
            json!({"identity":key})
        }
        "allow" if controller => {
            sqlx::query(
                "INSERT INTO public.tenant_mail_grants VALUES ($1,$2,$3,$4) ON CONFLICT DO NOTHING",
            )
            .bind(text(&v, "fromTenant")?)
            .bind(text(&v, "from")?)
            .bind(&tenant)
            .bind(text(&v, "to")?)
            .execute(&mut *tx)
            .await?;
            json!(true)
        }
        "send" => {
            let to = text(&v, "to")?;
            let dest = v["tenant"].as_str().unwrap_or(&tenant);
            if dest != tenant {
                let allowed: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT FROM public.tenant_mail_grants
                     WHERE (sender_tenant,sender,recipient_tenant,recipient)=($1,$2,$3,$4))",
                )
                .bind(&tenant)
                .bind(&member)
                .bind(dest)
                .bind(to)
                .fetch_one(&mut *tx)
                .await?;
                ensure!(allowed, "delivery not authorized");
            }
            let msg = Uuid::new_v4();
            let reply = if v["reply"].is_null() {
                None
            } else {
                Some(id(&v, "reply")?)
            };
            let thread = if let Some(parent) = reply {
                sqlx::query_scalar::<_, Uuid>(
                    "SELECT thread FROM sulion_scope.tenant_messages WHERE id=$1
                     AND (sender_tenant,sender,recipient_tenant,recipient)=($2,$3,$4,$5)",
                )
                .bind(parent)
                .bind(dest)
                .bind(to)
                .bind(&tenant)
                .bind(&member)
                .fetch_optional(&mut *tx)
                .await?
                .context("unknown incoming message")?
            } else {
                msg
            };
            sqlx::query(
                "INSERT INTO sulion_scope.tenant_messages
                 (id,thread,parent,sender_tenant,sender,recipient_tenant,recipient,body)
                 VALUES($1,$2,$3,$4,$5,$6,$7,$8)",
            )
            .bind(msg)
            .bind(thread)
            .bind(reply)
            .bind(&tenant)
            .bind(&member)
            .bind(dest)
            .bind(to)
            .bind(text(&v, "body")?)
            .execute(&mut *tx)
            .await?;
            json!({"id":msg,"thread":thread})
        }
        "messages" => {
            let messages = sqlx::query_scalar::<_, Value>(
                "SELECT to_jsonb(m) FROM sulion_scope.tenant_messages m
                 WHERE ($1 OR (sender_tenant,sender)=($2,$3) OR (recipient_tenant,recipient)=($2,$3))
                   AND (NOT $4 OR ((recipient_tenant,recipient)=($2,$3) AND read_at IS NULL))
                 ORDER BY sent_at DESC LIMIT 200",
            )
            .bind(controller)
            .bind(&tenant)
            .bind(&member)
            .bind(v["unread"] == true)
            .fetch_all(&mut *tx)
            .await?;
            Value::Array(messages)
        }
        "read" => {
            let r = sqlx::query(
                "UPDATE sulion_scope.tenant_messages SET read_at=now()
                 WHERE id=$1 AND (recipient_tenant,recipient)=($2,$3)",
            )
            .bind(id(&v, "id")?)
            .bind(&tenant)
            .bind(&member)
            .execute(&mut *tx)
            .await?;
            ensure!(r.rows_affected() == 1, "unknown recipient message");
            json!(true)
        }
        "begin" if controller => {
            let cwd = text(&v, "cwd")?;
            let run = Uuid::new_v4();
            sqlx::query(
                "INSERT INTO sulion_scope.tenant_runs(id,tenant_id,member,cwd,model) VALUES($1,$2,$3,$4,$5)",
            )
            .bind(run)
            .bind(&tenant)
            .bind(text(&v, "member")?)
            .bind(cwd)
            .bind(text(&v, "model")?)
            .execute(&mut *tx)
            .await?;
            json!({"id":run})
        }
        "bind" if controller => {
            let agent = text(&v, "agent")?;
            ensure!(matches!(agent, "claude" | "codex"), "invalid agent");
            let bound = sqlx::query(
                "INSERT INTO public.claude_sessions(session_uuid,agent,tenant_run_id)
                 SELECT $1,$2,id FROM sulion_scope.tenant_runs WHERE id=$3
                 ON CONFLICT(session_uuid) DO UPDATE
                 SET agent=EXCLUDED.agent, tenant_run_id=EXCLUDED.tenant_run_id
                 WHERE claude_sessions.tenant_run_id=EXCLUDED.tenant_run_id
                    OR claude_sessions.tenant_id IS NULL",
            )
            .bind(id(&v, "session")?)
            .bind(agent)
            .bind(id(&v, "id")?)
            .execute(&mut *tx)
            .await?;
            ensure!(
                bound.rows_affected() == 1,
                "unknown run or session already owned"
            );
            json!(true)
        }
        "running" if controller => Value::Array(
            sqlx::query_scalar::<_, Value>(
                "SELECT to_jsonb(r) FROM sulion_scope.tenant_runs r WHERE ended_at IS NULL",
            )
            .fetch_all(&mut *tx)
            .await?,
        ),
        "observe" if controller => {
            sqlx::query_scalar::<_, Value>(
                "SELECT to_jsonb(r) FROM sulion_scope.tenant_runs r WHERE id=$1",
            )
            .bind(id(&v, "id")?)
            .fetch_one(&mut *tx)
            .await?
        }
        "finish" if controller => {
            let r = sqlx::query(
                "UPDATE sulion_scope.tenant_runs SET ended_at=now(),status=$2 WHERE id=$1 AND ended_at IS NULL",
            )
            .bind(id(&v, "id")?)
            .bind(text(&v, "status")?)
            .execute(&mut *tx)
            .await?;
            ensure!(r.rows_affected() == 1, "unknown active run");
            json!(true)
        }
        _ => anyhow::bail!("operation not authorized"),
    };
    tx.commit().await?;
    Ok(response)
}
