//! The existing local control channel binds each request to an operator PTY
//! (enrolment), a member or a live run. A tenant name alone confers no access.
use crate::{brain, db, plans};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use uuid::Uuid;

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
        let owner:Uuid=sqlx::query_scalar("INSERT INTO public.tenant_members(tenant_id,member,controller) VALUES($1,'operator',true) RETURNING identity").bind(tenant).fetch_one(&mut *tx).await?;
        tx.commit().await?;
        return Ok(json!({"identity":owner}));
    }
    let (tenant,member,controller):(String,String,bool)=sqlx::query_as(
    "SELECT tenant_id,member,controller FROM public.tenant_members WHERE identity=$1
     UNION ALL SELECT tenant_id,member,false FROM public.tenant_runs WHERE id=$1 AND ended_at IS NULL")
   .bind(caller).fetch_optional(source).await?.context("unregistered tenant caller")?;
    // All generic services below use this fixed tenant for the complete call.
    let pool = db::scoped(source, &tenant).await?;
    let pool = &pool;
    let actor = plans::PlanActor {
        kind: "agent".into(),
        pty_session_id: None,
        agent_session_uuid: None,
    };
    match op {
   "who"=>Ok(json!({"tenant":tenant,"member":member,"controller":controller})),
   "add" if controller=>{
     let name=text(&v,"member")?;
     ensure!(name!="operator","reserved name");
     let key:Uuid=sqlx::query_scalar("INSERT INTO tenant_members (tenant_id,member) VALUES($1,$2) ON CONFLICT(tenant_id,member) DO UPDATE SET member=excluded.member RETURNING identity")
      .bind(&tenant).bind(name).fetch_one(pool).await?;
     Ok(json!({"identity":key}))
   }
   "allow" if controller=>{
     sqlx::query("INSERT INTO public.tenant_mail_grants VALUES ($1,$2,$3,$4) ON CONFLICT DO NOTHING")
      .bind(text(&v,"fromTenant")?).bind(text(&v,"from")?).bind(&tenant).bind(text(&v,"to")?).execute(pool).await?;
     Ok(json!(true))
   }
   "send"=>{
     let to=text(&v,"to")?;
     let dest=v["tenant"].as_str().unwrap_or(&tenant);
     if dest!=tenant {
       let allowed:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM public.tenant_mail_grants WHERE (sender_tenant,sender,recipient_tenant,recipient)=($1,$2,$3,$4))")
         .bind(&tenant).bind(&member).bind(dest).bind(to).fetch_one(pool).await?;
       ensure!(allowed,"delivery not authorized");
     }
     let msg=Uuid::new_v4();
     let reply=if v["reply"].is_null(){None}else{Some(id(&v,"reply")?)};
     let thread=if let Some(parent)=reply {
       sqlx::query_scalar::<_,Uuid>("SELECT thread FROM tenant_messages WHERE id=$1 AND (sender_tenant,sender,recipient_tenant,recipient)=($2,$3,$4,$5)")
         .bind(parent).bind(dest).bind(to).bind(&tenant).bind(&member).fetch_optional(pool).await?.context("unknown incoming message")?
     }else{msg};
     sqlx::query("INSERT INTO tenant_messages (id,thread,parent,sender_tenant,sender,recipient_tenant,recipient,body) VALUES($1,$2,$3,$4,$5,$6,$7,$8)")
      .bind(msg).bind(thread).bind(reply).bind(&tenant).bind(&member).bind(dest).bind(to).bind(text(&v,"body")?).execute(pool).await?;
     Ok(json!({"id":msg,"thread":thread}))
   }
   "messages"=>Ok(json!(sqlx::query_scalar::<_,Value>("SELECT to_jsonb(m) FROM tenant_messages m WHERE
     ($1 OR (sender_tenant,sender)=($2,$3) OR (recipient_tenant,recipient)=($2,$3))
     AND (NOT $4 OR ((recipient_tenant,recipient)=($2,$3) AND read_at IS NULL)) ORDER BY sent_at DESC LIMIT 200")
    .bind(controller).bind(&tenant).bind(&member).bind(v["unread"]==true).fetch_all(pool).await?)),
   "read"=>{
     let r=sqlx::query("UPDATE tenant_messages SET read_at=now() WHERE id=$1 AND (recipient_tenant,recipient)=($2,$3)")
      .bind(id(&v,"id")?).bind(&tenant).bind(&member).execute(pool).await?;
     ensure!(r.rows_affected()==1,"unknown recipient message");Ok(json!(true))
   }
   "plans"=>Ok(json!(plans::list_open_summaries(pool).await?)),
   "plan"=>Ok(json!(plans::get(pool,id(&v,"id")?).await?)),
   "createPlan"=>{let mut input:plans::CreatePlanInput=serde_json::from_value(v["plan"].clone())?;input.attach_current_pty=false;Ok(json!(plans::create(pool,input,&actor).await?))},
   "phase"=>Ok(json!(plans::update_phase(pool,id(&v,"id")?,id(&v,"phase")?,serde_json::from_value(v["changes"].clone())?,&actor,false).await?)),
   "recall"=>Ok(json!(brain::effective_knowledge(pool,serde_json::from_value(v["query"].clone())?).await?)),
   "search"=>Ok(json!(sqlx::query_scalar::<_,Value>("SELECT jsonb_build_object('session',session_uuid,'turn',turn_id,'text',left(document,4000)) FROM timeline_turns CROSS JOIN LATERAL (SELECT concat_ws(' ',user_prompt_text,markdown) AS document) d WHERE strpos(lower(document),lower($1))>0 ORDER BY start_timestamp DESC LIMIT 50").bind(text(&v,"q")?).fetch_all(pool).await?)),
   "begin" if controller=>{
      let cwd=text(&v,"cwd")?;
      let run=Uuid::new_v4();
      let mut tx=pool.begin().await?;
      let ready:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM public.tenant_ingest_heartbeat WHERE checked_at > now()-interval '30 seconds')").fetch_one(&mut *tx).await?;
      ensure!(ready,"tenant-aware ingester offline");
      sqlx::query("INSERT INTO tenant_runs(id,tenant_id,member,cwd,model) VALUES($1,$2,$3,$4,$5)")
        .bind(run).bind(&tenant).bind(text(&v,"member")?).bind(cwd).bind(text(&v,"model")?).execute(&mut *tx).await?;
      tx.commit().await?;
      Ok(json!({"id":run}))
   }
   "bind" if controller=>{
      let agent=text(&v,"agent")?;
      ensure!(matches!(agent,"claude"|"codex"),"invalid agent");
      let bound=sqlx::query("INSERT INTO public.claude_sessions(session_uuid,agent,tenant_run_id)
        SELECT $1,$2,id FROM tenant_runs WHERE id=$3
        ON CONFLICT(session_uuid) DO UPDATE SET agent=EXCLUDED.agent,tenant_run_id=EXCLUDED.tenant_run_id
        WHERE claude_sessions.tenant_run_id=EXCLUDED.tenant_run_id OR claude_sessions.tenant_id IS NULL")
        .bind(id(&v,"session")?).bind(agent).bind(id(&v,"id")?).execute(pool).await?;
      ensure!(bound.rows_affected()==1,"unknown run or session already owned");
      Ok(json!(true))
   }
   "running" if controller=>Ok(json!(sqlx::query_scalar::<_,Value>("SELECT to_jsonb(r) FROM tenant_runs r WHERE ended_at IS NULL").fetch_all(pool).await?)),
   "observe" if controller=>Ok(sqlx::query_scalar::<_,Value>("SELECT to_jsonb(r) FROM tenant_runs r WHERE id=$1").bind(id(&v,"id")?).fetch_one(pool).await?),
   "finish" if controller=>{
     let r=sqlx::query("UPDATE tenant_runs SET ended_at=now(),status=$2,output=right($3,32768) WHERE id=$1 AND ended_at IS NULL")
      .bind(id(&v,"id")?).bind(text(&v,"status")?).bind(text(&v,"output")?).execute(pool).await?;
     ensure!(r.rows_affected()==1,"unknown active run");Ok(json!(true))
   }
   _=>anyhow::bail!("operation not authorized")
 }
}
