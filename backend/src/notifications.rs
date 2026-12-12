//! Persistent Sulion notifications for autonomous maintenance bots and
//! operator-attention events.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::db::Pool;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NotificationSeverity {
    Info,
    Warning,
    ActionRequired,
}

impl NotificationSeverity {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Warning => "warning",
            Self::ActionRequired => "action_required",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationState {
    Open,
    Acknowledged,
    Resolved,
    Dismissed,
}

impl NotificationState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Acknowledged => "acknowledged",
            Self::Resolved => "resolved",
            Self::Dismissed => "dismissed",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct NotificationView {
    pub id: Uuid,
    pub kind: String,
    pub severity: String,
    pub repo_name: Option<String>,
    pub workspace_id: Option<Uuid>,
    pub session_uuid: Option<Uuid>,
    pub run_url: Option<String>,
    pub brain_memory_id: Option<Uuid>,
    pub title: String,
    pub summary: String,
    pub details_json: Value,
    pub dedupe_key: Option<String>,
    pub state: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub resolved_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone)]
pub struct CreateNotification {
    pub kind: String,
    pub severity: NotificationSeverity,
    pub repo_name: Option<String>,
    pub workspace_id: Option<Uuid>,
    pub session_uuid: Option<Uuid>,
    pub run_url: Option<String>,
    pub brain_memory_id: Option<Uuid>,
    pub title: String,
    pub summary: String,
    pub details_json: Value,
    pub dedupe_key: Option<String>,
}

/// Inserts a new notification, or updates an existing open/acknowledged
/// notification with the same `dedupe_key` so retries never spam the inbox.
pub async fn create_or_update(
    pool: &Pool,
    input: CreateNotification,
) -> anyhow::Result<NotificationView> {
    let title = input.title.trim();
    anyhow::ensure!(!title.is_empty(), "notification title cannot be empty");
    let summary = input.summary.trim();
    anyhow::ensure!(!summary.is_empty(), "notification summary cannot be empty");

    if let Some(ref key) = input.dedupe_key {
        let existing: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM notifications
              WHERE dedupe_key = $1 AND state IN ('open', 'acknowledged')
              LIMIT 1",
        )
        .bind(key)
        .fetch_optional(pool)
        .await?;
        if let Some(id) = existing {
            let updated: NotificationView = sqlx::query_as(
                "UPDATE notifications
                    SET kind = $2,
                        severity = $3,
                        repo_name = COALESCE($4, repo_name),
                        workspace_id = COALESCE($5, workspace_id),
                        session_uuid = COALESCE($6, session_uuid),
                        run_url = COALESCE($7, run_url),
                        brain_memory_id = COALESCE($8, brain_memory_id),
                        title = $9,
                        summary = $10,
                        details_json = $11,
                        state = 'open',
                        updated_at = NOW(),
                        resolved_at = NULL
                  WHERE id = $1
                 RETURNING id, kind, severity, repo_name, workspace_id, session_uuid,
                           run_url, brain_memory_id, title, summary, details_json,
                           dedupe_key, state, created_at, updated_at, resolved_at",
            )
            .bind(id)
            .bind(&input.kind)
            .bind(input.severity.as_str())
            .bind(&input.repo_name)
            .bind(input.workspace_id)
            .bind(input.session_uuid)
            .bind(&input.run_url)
            .bind(input.brain_memory_id)
            .bind(title)
            .bind(summary)
            .bind(&input.details_json)
            .fetch_one(pool)
            .await?;
            return Ok(updated);
        }
    }

    let id = Uuid::new_v4();
    let inserted: NotificationView = sqlx::query_as(
        "INSERT INTO notifications (
             id, kind, severity, repo_name, workspace_id, session_uuid,
             run_url, brain_memory_id, title, summary, details_json, dedupe_key
         )
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)
         RETURNING id, kind, severity, repo_name, workspace_id, session_uuid,
                   run_url, brain_memory_id, title, summary, details_json,
                   dedupe_key, state, created_at, updated_at, resolved_at",
    )
    .bind(id)
    .bind(&input.kind)
    .bind(input.severity.as_str())
    .bind(&input.repo_name)
    .bind(input.workspace_id)
    .bind(input.session_uuid)
    .bind(&input.run_url)
    .bind(input.brain_memory_id)
    .bind(title)
    .bind(summary)
    .bind(&input.details_json)
    .bind(&input.dedupe_key)
    .fetch_one(pool)
    .await?;
    Ok(inserted)
}

#[derive(Debug, Default, Deserialize)]
pub struct ListNotificationsQuery {
    pub state: Option<String>,
    pub repo: Option<String>,
    pub include_closed: Option<bool>,
    pub limit: Option<i64>,
}

pub async fn list(
    pool: &Pool,
    query: &ListNotificationsQuery,
) -> anyhow::Result<Vec<NotificationView>> {
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let include_closed = query.include_closed.unwrap_or(false);
    let rows: Vec<NotificationView> = sqlx::query_as(
        "SELECT id, kind, severity, repo_name, workspace_id, session_uuid,
                run_url, brain_memory_id, title, summary, details_json,
                dedupe_key, state, created_at, updated_at, resolved_at
           FROM notifications
          WHERE ($1::text IS NULL OR state = $1)
            AND ($2::text IS NULL OR repo_name = $2)
            AND ($1::text IS NOT NULL OR $3::boolean OR state IN ('open', 'acknowledged'))
          ORDER BY
                CASE state WHEN 'open' THEN 0 WHEN 'acknowledged' THEN 1 ELSE 2 END,
                CASE severity WHEN 'action_required' THEN 0 WHEN 'warning' THEN 1 ELSE 2 END,
                updated_at DESC
          LIMIT $4",
    )
    .bind(query.state.as_deref())
    .bind(query.repo.as_deref())
    .bind(include_closed)
    .bind(limit)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

pub async fn list_active_for_app_state(pool: &Pool) -> anyhow::Result<Vec<NotificationView>> {
    list(
        pool,
        &ListNotificationsQuery {
            include_closed: Some(false),
            limit: Some(50),
            ..Default::default()
        },
    )
    .await
}

pub async fn get(pool: &Pool, id: Uuid) -> anyhow::Result<Option<NotificationView>> {
    let row: Option<NotificationView> = sqlx::query_as(
        "SELECT id, kind, severity, repo_name, workspace_id, session_uuid,
                run_url, brain_memory_id, title, summary, details_json,
                dedupe_key, state, created_at, updated_at, resolved_at
           FROM notifications
          WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    Ok(row)
}

pub async fn update_state(
    pool: &Pool,
    id: Uuid,
    state: NotificationState,
) -> anyhow::Result<Option<NotificationView>> {
    let resolved = matches!(
        state,
        NotificationState::Resolved | NotificationState::Dismissed
    );
    let row: Option<NotificationView> = sqlx::query_as(
        "UPDATE notifications
            SET state = $2,
                updated_at = NOW(),
                resolved_at = CASE WHEN $3 THEN NOW() ELSE NULL END
          WHERE id = $1
         RETURNING id, kind, severity, repo_name, workspace_id, session_uuid,
                   run_url, brain_memory_id, title, summary, details_json,
                   dedupe_key, state, created_at, updated_at, resolved_at",
    )
    .bind(id)
    .bind(state.as_str())
    .bind(resolved)
    .fetch_optional(pool)
    .await?;
    Ok(row)
}

pub async fn resolve_by_dedupe_key(pool: &Pool, dedupe_key: &str) -> anyhow::Result<u64> {
    let result = sqlx::query(
        "UPDATE notifications
            SET state = 'resolved',
                updated_at = NOW(),
                resolved_at = NOW()
          WHERE dedupe_key = $1 AND state IN ('open', 'acknowledged')",
    )
    .bind(dedupe_key)
    .execute(pool)
    .await?;
    Ok(result.rows_affected())
}
