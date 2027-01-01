use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::PgConnection;
use uuid::Uuid;

use super::model::{PlanActor, PlanNodeView};
use super::{
    bump_node_revision, insert_event, lock_visible_node, nodes, required_text, validate_actor,
    MAX_TITLE_CHARS,
};
use crate::db::Pool;

pub fn add_node_urls(value: &mut Value, base: &url::Url) {
    let Some(id) = value["id"].as_str() else {
        return;
    };
    let mut url = base.clone();
    url.query_pairs_mut().append_pair("node", id);
    value["url"] = json!(url.as_str());
    if let Some(children) = value["children"].as_array_mut() {
        for child in children {
            if let Some(child_id) = child["id"].as_str() {
                let mut child_url = base.clone();
                child_url.query_pairs_mut().append_pair("node", child_id);
                child["url"] = json!(child_url.as_str());
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, sqlx::FromRow)]
pub struct Diagram {
    pub workspace_id: Uuid,
    pub room_id: String,
    pub title: String,
}

impl Diagram {
    pub fn result(&self) -> Value {
        json!({
            "workspace_id": self.workspace_id,
            "room_id": self.room_id,
            "title": self.title,
            "url": self.url(),
        })
    }

    pub fn url(&self) -> String {
        format!("https://arconis.ahara.io/#room={}", self.room_id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeDiagramView {
    #[serde(flatten)]
    pub diagram: Diagram,
    pub object_id: String,
    pub url: String,
}

#[derive(sqlx::FromRow)]
struct NodeDiagramRow {
    workspace_id: Uuid,
    room_id: String,
    title: String,
    object_id: String,
}

pub async fn register(
    pool: &Pool,
    repo: &str,
    workspace_id: Uuid,
    room_id: &str,
    title: &str,
) -> anyhow::Result<Diagram> {
    validate_repo(repo)?;
    anyhow::ensure!(
        room_id.len() == 48
            && room_id
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')),
        "expected an ordinary Arconis room ID"
    );
    let title = required_text(title, "diagram title", MAX_TITLE_CHARS)?;
    let result = sqlx::query_as(
        "INSERT INTO repo_arconis_diagrams (repo_name, workspace_id, room_id, title) \
         VALUES ($1, $2, $3, $4) \
         ON CONFLICT (repo_name, workspace_id) DO UPDATE SET title = EXCLUDED.title \
         WHERE repo_arconis_diagrams.room_id = EXCLUDED.room_id \
         RETURNING workspace_id, room_id, title",
    )
    .bind(repo)
    .bind(workspace_id)
    .bind(room_id)
    .bind(title)
    .fetch_optional(pool)
    .await?;
    result.ok_or_else(|| {
        anyhow::anyhow!("this workspace is already registered with a different room")
    })
}

pub async fn list_repo(pool: &Pool, repo: &str) -> anyhow::Result<Vec<Diagram>> {
    validate_repo(repo)?;
    Ok(sqlx::query_as(
        "SELECT workspace_id, room_id, title FROM repo_arconis_diagrams \
         WHERE repo_name = $1 ORDER BY title, workspace_id",
    )
    .bind(repo)
    .fetch_all(pool)
    .await?)
}

pub async fn attach_to_node(
    pool: &Pool,
    node_id: Uuid,
    workspace_id: Uuid,
    object_id: &str,
    actor: &PlanActor,
) -> anyhow::Result<PlanNodeView> {
    validate_actor(actor)?;
    let object_id = object_id.trim();
    validate_object_id(object_id)?;

    let mut tx = pool.begin().await?;
    let node = lock_visible_node(&mut tx, node_id).await?;
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS( \
             SELECT 1 FROM repo_arconis_diagrams \
              WHERE repo_name = $1 AND workspace_id = $2 \
         )",
    )
    .bind(&node.repo_name)
    .bind(workspace_id)
    .fetch_one(&mut *tx)
    .await?;
    anyhow::ensure!(
        exists,
        "register the Arconis workspace in this node's repo first"
    );

    let inserted = sqlx::query(
        "INSERT INTO plan_node_diagrams (node_id, workspace_id, object_id, created_at) \
         VALUES ($1, $2, $3, NOW()) \
         ON CONFLICT (node_id, workspace_id, object_id) DO NOTHING",
    )
    .bind(node_id)
    .bind(workspace_id)
    .bind(object_id)
    .execute(&mut *tx)
    .await?;

    if inserted.rows_affected() > 0 {
        let rev = bump_node_revision(&mut tx, node_id).await?;
        insert_event(
            &mut tx,
            node_id,
            "diagram_attached",
            actor,
            None,
            None,
            None,
            None,
            None,
            Some(rev),
            Some(json!({
                "workspace_id": workspace_id,
                "object_id": object_id,
            })),
        )
        .await?;
    }
    tx.commit().await?;
    nodes::get_node(pool, node_id).await
}

pub async fn detach_from_node(
    pool: &Pool,
    node_id: Uuid,
    workspace_id: Uuid,
    object_id: Option<&str>,
    actor: &PlanActor,
) -> anyhow::Result<PlanNodeView> {
    validate_actor(actor)?;
    let mut tx = pool.begin().await?;
    let _node = lock_visible_node(&mut tx, node_id).await?;

    let deleted = match object_id {
        Some(obj) => {
            sqlx::query(
                "DELETE FROM plan_node_diagrams \
                  WHERE node_id = $1 AND workspace_id = $2 AND object_id = $3",
            )
            .bind(node_id)
            .bind(workspace_id)
            .bind(obj.trim())
            .execute(&mut *tx)
            .await?
        }
        None => {
            sqlx::query(
                "DELETE FROM plan_node_diagrams \
                  WHERE node_id = $1 AND workspace_id = $2",
            )
            .bind(node_id)
            .bind(workspace_id)
            .execute(&mut *tx)
            .await?
        }
    };

    if deleted.rows_affected() > 0 {
        let rev = bump_node_revision(&mut tx, node_id).await?;
        insert_event(
            &mut tx,
            node_id,
            "diagram_detached",
            actor,
            None,
            None,
            None,
            None,
            None,
            Some(rev),
            Some(json!({
                "workspace_id": workspace_id,
                "object_id": object_id,
            })),
        )
        .await?;
    }
    tx.commit().await?;
    nodes::get_node(pool, node_id).await
}

pub(crate) async fn node_diagrams(
    connection: &mut PgConnection,
    repo: &str,
    node_id: Uuid,
) -> anyhow::Result<Vec<NodeDiagramView>> {
    let rows: Vec<NodeDiagramRow> = sqlx::query_as(
        "SELECT d.workspace_id, r.room_id, r.title, d.object_id \
           FROM plan_node_diagrams d \
           JOIN repo_arconis_diagrams r \
             ON r.repo_name = $1 AND r.workspace_id = d.workspace_id \
          WHERE d.node_id = $2 \
          ORDER BY r.title, d.workspace_id, d.object_id",
    )
    .bind(repo)
    .bind(node_id)
    .fetch_all(connection)
    .await?;

    Ok(rows
        .into_iter()
        .map(|row| {
            let diagram = Diagram {
                workspace_id: row.workspace_id,
                room_id: row.room_id,
                title: row.title,
            };
            let url = if row.object_id.is_empty() {
                diagram.url()
            } else {
                format!("{}&item={}", diagram.url(), row.object_id)
            };
            NodeDiagramView {
                diagram,
                object_id: row.object_id,
                url,
            }
        })
        .collect())
}

fn validate_object_id(object_id: &str) -> anyhow::Result<()> {
    if object_id.is_empty() {
        return Ok(());
    }
    let mut bytes = object_id.bytes();
    anyhow::ensure!(
        bytes
            .next()
            .is_some_and(|first| first.is_ascii_alphabetic() || first == b'_')
            && bytes.all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-')),
        "invalid Arconis object ID: {object_id}"
    );
    Ok(())
}

fn validate_repo(repo: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        crate::workspace::is_valid_repo_name(repo),
        "invalid repo name"
    );
    Ok(())
}
