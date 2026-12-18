//! Project-wide direction survives sprint rollover. Reviews may reaffirm it.
use crate::db::Pool;
use anyhow::{ensure, Context};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Command {
    Show,
    History,
    Publish {
        revision: i64,
        body: Option<String>,
        review: Option<String>,
    },
}

pub(super) const USAGE: &str = "sulion project vision REPO [history]
sulion project vision REPO set --revision N [--review \"decision and evidence\"] < vision.md
sulion project vision REPO review --revision N < retrospective.md
Read first. Start at revision 0. A review alone keeps the current vision.";

pub(super) fn parse(args: &[String]) -> anyhow::Result<Command> {
    let (operation, revision, review) = match args {
        [] => return Ok(Command::Show),
        [op] if op == "history" => return Ok(Command::History),
        [op, flag, n] if flag == "--revision" && matches!(op.as_str(), "set" | "review") => {
            (op, n, None)
        }
        [op, flag, n, note, text] if op == "set" && flag == "--revision" && note == "--review" => {
            (op, n, Some(text.clone()))
        }
        _ => anyhow::bail!("{USAGE}"),
    };
    let revision = revision.parse().context("expected a numeric revision")?;
    ensure!(revision >= 0, "revision must be nonnegative");
    use std::io::IsTerminal;
    ensure!(
        !std::io::stdin().is_terminal(),
        "pipe the text on stdin or redirect a file"
    );
    let text = std::io::read_to_string(std::io::stdin().lock())?;
    let (body, review) = if operation == "review" {
        (None, Some(text))
    } else {
        (Some(text), review)
    };
    Ok(Command::Publish {
        revision,
        body,
        review,
    })
}

pub(super) async fn dispatch(
    pool: &Pool,
    scope: &str,
    pty: Option<Uuid>,
    repo: &str,
    command: Command,
) -> anyhow::Result<Value> {
    ensure!(!repo.trim().is_empty(), "repository required");
    let history = matches!(command, Command::History);
    if let Command::Publish {
        revision,
        body,
        review,
    } = command
    {
        let author = pty.context("publish from a project session")?;
        ensure!(scope != "*", "tenant overrides are for reads only");
        ensure!(revision >= 0, "revision must be nonnegative");
        ensure!(
            revision > 0 || body.is_some(),
            "set the initial vision before reviewing it"
        );
        ensure!(
            body.is_some() || review.is_some(),
            "supply a vision or review"
        );
        for text in body.iter().chain(&review) {
            ensure!(
                !text.trim().is_empty(),
                "vision and review text cannot be blank"
            );
        }
        let allowed: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM pty_sessions p JOIN session_owners o ON o.id=p.id
              WHERE p.id=$1 AND p.repo=$2 AND o.tenant_id=$3 AND o.project_role IS NOT NULL)",
        )
        .bind(author)
        .bind(repo)
        .bind(scope)
        .fetch_one(pool)
        .await?;
        ensure!(
            allowed,
            "publish from this project's own session and tenant"
        );
        // The next revision is allocated only against the latest version. The
        // unique key also rejects concurrent writers who saw the same version.
        let saved: Option<Value> = sqlx::query_scalar(
            "WITH prior AS (
                SELECT revision,body FROM project_vision_revisions
                WHERE owner_id=tenant_root($1) AND repo=$2 ORDER BY revision DESC LIMIT 1
             )
             INSERT INTO project_vision_revisions(owner_id,repo,author_id,revision,body,review)
             SELECT tenant_root($1),$2,$3,$4::bigint+1,coalesce($5,(SELECT body FROM prior)),$6
             WHERE coalesce((SELECT revision FROM prior),0)=$4
             ON CONFLICT DO NOTHING
             RETURNING jsonb_build_object('revision',revision,'created_at',created_at)",
        )
        .bind(scope)
        .bind(repo)
        .bind(author)
        .bind(revision)
        .bind(body)
        .bind(review)
        .fetch_optional(pool)
        .await?;
        return saved.with_context(|| format!(
            "stale vision revision {revision}. Reread with sulion project vision {repo} before editing"
        ));
    }

    // Return the last strategic review time even after ordinary wording edits.
    let rows: Vec<Value> = sqlx::query_scalar(
        "WITH revisions AS (
            SELECT v.*, o.tenant_id AS tenant, o.project_role AS author_role,
                   min(v.created_at) OVER (PARTITION BY v.owner_id) AS first_published_at,
                   row_number() OVER (PARTITION BY v.owner_id ORDER BY v.revision DESC) AS n,
                   max(v.created_at) FILTER (WHERE v.review IS NOT NULL)
                     OVER (PARTITION BY v.owner_id ORDER BY v.revision) AS last_review_at
            FROM project_vision_revisions v JOIN session_owners o ON o.id=v.author_id
            WHERE v.repo=$1 AND owner_visible(v.owner_id,$2)
         )
         SELECT to_jsonb(r)-'owner_id'-'n' FROM revisions r WHERE $3 OR n=1
         ORDER BY tenant,revision DESC",
    )
    .bind(repo)
    .bind(scope)
    .bind(history)
    .fetch_all(pool)
    .await?;
    if history || scope == "*" {
        Ok(Value::Array(rows))
    } else {
        Ok(rows.into_iter().next().unwrap_or_else(|| {
            json!({
                "repo":repo, "tenant":scope, "revision":0, "body":null, "last_review_at":null
            })
        }))
    }
}
