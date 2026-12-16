//! Role inboxes are views over one persistent repository conversation.
use crate::{
    correlate::{self, ControlRequest},
    db::Pool,
    tenant,
};
use anyhow::{ensure, Context};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::ffi::OsString;
use uuid::Uuid;

#[derive(Debug, PartialEq, Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Request {
    Send { recipient: String, body: String },
    Inbox { after: Option<i64> },
    List { after: Option<i64> },
}

pub(crate) async fn dispatch(
    pool: &Pool,
    sender: Uuid,
    repo: &str,
    request: Request,
) -> anyhow::Result<Value> {
    match request {
        Request::Send { recipient, body } => {
            ensure!(
                !recipient.trim().is_empty() && !body.trim().is_empty(),
                "recipient and message are required"
            );
            let id: i64 = sqlx::query_scalar(
                "INSERT INTO agent_messages(sender_id,repo,recipient,body)
                VALUES($1,$2,$3,$4) RETURNING id",
            )
            .bind(sender)
            .bind(repo)
            .bind(recipient.trim())
            .bind(body)
            .fetch_one(pool)
            .await?;
            Ok(json!({"id":id}))
        }
        Request::Inbox { after } => {
            let role: String = sqlx::query_scalar(
                "SELECT project_role FROM session_owners WHERE id=$1 AND project_role IS NOT NULL",
            )
            .bind(sender)
            .fetch_optional(pool)
            .await?
            .context("inbox needs a project role")?;
            list(pool, &tenant::current(), repo, Some(&role), after).await
        }
        Request::List { after } => list(pool, &tenant::current(), repo, None, after).await,
    }
}

pub(crate) async fn list(
    pool: &Pool,
    scope: &str,
    repo: &str,
    recipient: Option<&str>,
    after: Option<i64>,
) -> anyhow::Result<Value> {
    let mut rows: Vec<Value> = sqlx::query_scalar(
        "SELECT to_jsonb(m) || jsonb_build_object(
            'sender_role',o.project_role,'tenant',o.tenant_id)
        FROM agent_messages m JOIN session_owners o ON o.id=m.sender_id
        WHERE m.repo=$1 AND owner_visible(m.sender_id,$2)
        AND ($3::text IS NULL OR m.recipient=$3) AND ($4::bigint IS NULL OR m.id>$4)
        ORDER BY CASE WHEN $4 IS NULL THEN -m.id ELSE m.id END LIMIT 100",
    )
    .bind(repo)
    .bind(scope)
    .bind(recipient)
    .bind(after)
    .fetch_all(pool)
    .await?;
    if after.is_none() {
        rows.reverse();
    }
    Ok(Value::Array(rows))
}

pub(crate) fn after(args: &[String]) -> anyhow::Result<Option<i64>> {
    match args {
        [] => Ok(None),
        [flag, id] if flag == "--after" => Ok(Some(id.parse()?)),
        _ => anyhow::bail!("expected --after ID"),
    }
}

pub async fn cli(args: &[OsString]) -> anyhow::Result<i32> {
    let mut args: Vec<_> = args
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let scope = tenant::take_scope(&mut args)?;
    let request = match args.as_slice() {
        [cmd, recipient, body] if cmd == "send" => Request::Send {
            recipient: recipient.clone(),
            body: body.clone(),
        },
        [cmd, rest @ ..] if cmd == "list" => Request::List {
            after: after(rest)?,
        },
        [cmd, rest @ ..] if cmd == "inbox" => Request::Inbox {
            after: after(rest)?,
        },
        _ => {
            println!(
                "sulion message send ROLE BODY
sulion message inbox [--after ID]
sulion message list [--after ID] [--tenant NAME | --all-tenants]"
            );
            return Ok(
                if args.is_empty() || matches!(args[0].as_str(), "help" | "--help") {
                    0
                } else {
                    2
                },
            );
        }
    };
    let call = correlate::call(ControlRequest::Message(request));
    let reply = match scope {
        Some(scope) => tenant::SCOPE.scope(scope, call).await?,
        None => call.await?,
    };
    if let Some(error) = reply.error {
        anyhow::bail!("{error}");
    }
    println!("{}", reply.data.unwrap_or(Value::Null));
    Ok(0)
}
