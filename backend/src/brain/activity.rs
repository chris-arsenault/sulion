use chrono::{DateTime, Duration, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::db::Pool;

use super::evidence::EvidenceSource;
use super::inquiries::{self, InquirySummary, ListInquiriesQuery};
use super::Error;

pub const DAILY_WINDOW_DAYS: i64 = 7;
pub const BACKFILL_SLICE_DAYS: i64 = 14;

const DEFAULT_LEAD_LIMIT: i64 = 20;
const DEFAULT_SEARCH_LIMIT: i64 = 20;
const OPEN_TURN_PAGE_SIZE: usize = 8;
const CHARACTERS_PER_PART: i32 = 4000;

const SCOPED_TURNS: &str = "SELECT r.repo_name AS repository, t.session_uuid, t.turn_id, t.turn_ord, s.agent,
       t.start_timestamp, t.end_timestamp, t.event_count, t.preview, t.user_prompt_text, t.markdown,
       s.purged_at IS NOT NULL AS archived, t.is_sidechain_turn,
       (done.end_timestamp, done.event_count) IS NOT DISTINCT FROM
           (t.end_timestamp, t.event_count) AS reviewed
FROM timeline_turns t
JOIN visible_sessions((SELECT scope FROM tenant_filter)) s USING (session_uuid)
LEFT JOIN pty_sessions p ON p.id = s.pty_session_id
LEFT JOIN agent_session_metadata metadata USING (session_uuid)
JOIN LATERAL (
    SELECT repo_name FROM repo_runtime_state r
    WHERE r.exists AND (r.repo_name = p.repo OR starts_with(metadata.cwd || '/', r.path || '/'))
    ORDER BY (r.repo_name = p.repo) DESC NULLS LAST, length(r.path) DESC
    LIMIT 1
) r ON TRUE
LEFT JOIN brain_reviewed_turns done ON (done.session_uuid, done.turn_id) = (t.session_uuid, t.turn_id)";

const TURN_OFFSETS: &str =
    "SELECT byte_offset FROM timeline_items WHERE session_uuid = $1 AND turn_id = $2
    UNION SELECT $2
    UNION SELECT call_offset FROM timeline_operations WHERE session_uuid = $1 AND turn_id = $2
    UNION SELECT changed_at FROM timeline_operations WHERE session_uuid = $1 AND turn_id = $2";

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize, Serialize, JsonSchema, sqlx::FromRow,
)]
pub struct TurnKey {
    pub session_uuid: Uuid,
    pub turn_id: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize, Serialize, JsonSchema)]
pub struct PlanEventKey {
    #[serde(alias = "plan_id")]
    pub node_id: Uuid,
    pub event_id: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
pub struct LeadsQuery {
    pub repository: Option<String>,
    pub since: Option<DateTime<Utc>>,
    pub until: Option<DateTime<Utc>>,
    /// When true (default), return only unreviewed turns, plan events, and deployments.
    #[serde(default = "default_true")]
    pub only_unreviewed: bool,
    pub limit: Option<i64>,
}

impl Default for LeadsQuery {
    fn default() -> Self {
        Self {
            repository: None,
            since: None,
            until: None,
            only_unreviewed: true,
            limit: None,
        }
    }
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct FollowupLead {
    pub session_uuid: Uuid,
    pub turn_id: i64,
    pub repository: String,
    pub agent: String,
    pub turn_number: i64,
    pub error_operation_count: i64,
    pub end_timestamp: DateTime<Utc>,
    pub preview: String,
    pub reviewed: bool,
}

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct PlanChangeLead {
    pub node_id: Uuid,
    pub event_id: i64,
    pub node_title: String,
    pub repository: String,
    pub event_type: String,
    pub actor_kind: String,
    pub from_state: Option<String>,
    pub to_state: Option<String>,
    pub note: Option<String>,
    pub created_at: DateTime<Utc>,
    pub reviewed: bool,
}

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct DeploymentLead {
    pub id: Uuid,
    pub repository: String,
    pub revision: String,
    pub outcome: String,
    pub rework: Option<bool>,
    pub deployed_at: DateTime<Utc>,
    pub failed_at: Option<DateTime<Utc>>,
    pub recovered_at: Option<DateTime<Utc>>,
    pub source_url: String,
    pub reviewed: bool,
}

#[derive(Debug, Serialize)]
pub struct ActivityLeads {
    pub window_since: DateTime<Utc>,
    pub window_until: DateTime<Utc>,
    pub user_followups: Vec<FollowupLead>,
    pub plan_changes: Vec<PlanChangeLead>,
    pub deployments: Vec<DeploymentLead>,
    pub open_inquiries: Vec<InquirySummary>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BackfillStatus {
    pub oldest_covered_at: DateTime<Utc>,
    pub earliest_activity_at: Option<DateTime<Utc>>,
    pub next_slice_since: Option<DateTime<Utc>>,
    pub next_slice_until: Option<DateTime<Utc>>,
    pub complete: bool,
    pub completed_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
pub struct ActivitySearchQuery {
    pub repository: Option<String>,
    pub session_uuid: Option<Uuid>,
    pub agent: Option<String>,
    pub query: Option<String>,
    /// Include already-reviewed turns. Defaults to true when a query or session is given,
    /// false when browsing pending activity without filters.
    pub include_reviewed: Option<bool>,
    pub since: Option<DateTime<Utc>>,
    pub until: Option<DateTime<Utc>>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct TurnSummary {
    #[sqlx(flatten)]
    #[serde(flatten)]
    pub key: TurnKey,
    pub repository: String,
    pub agent: String,
    pub start_timestamp: DateTime<Utc>,
    pub end_timestamp: DateTime<Utc>,
    pub preview: String,
    pub archived: bool,
    pub is_sidechain_turn: bool,
    pub reviewed: bool,
}

#[derive(Debug, Serialize)]
pub struct ActivityPage<T> {
    pub items: Vec<T>,
    pub next_offset: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
pub struct OpenTurnQuery {
    pub session_uuid: Uuid,
    pub turn_id: i64,
    #[serde(default)]
    pub offset: i64,
}

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct TurnOperationSummary {
    pub operation_ord: i32,
    pub name: String,
    pub operation_category: Option<String>,
    pub operation_type: Option<String>,
    pub is_error: bool,
}

#[derive(Debug, Serialize)]
pub struct OpenedSourcePart {
    /// Durable evidence locator ready to pass into create_memory, revise_memory,
    /// upsert_episode, or open_inquiry.
    pub locator: EvidenceSource,
    pub character_offset: i32,
    pub content: String,
}

#[derive(Debug, Serialize)]
pub struct OpenedTurn {
    pub turn: TurnSummary,
    pub operations: Vec<TurnOperationSummary>,
    pub parts: Vec<OpenedSourcePart>,
    pub next_offset: Option<i64>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
pub struct MarkReviewedInput {
    #[serde(default)]
    pub turns: Vec<TurnKey>,
    #[serde(default)]
    pub plan_events: Vec<PlanEventKey>,
    #[serde(default)]
    pub deployments: Vec<Uuid>,
}

#[derive(Debug, Serialize)]
pub struct MarkReviewedReceipt {
    pub marked_turns: usize,
    pub marked_plan_events: usize,
    pub marked_deployments: usize,
}

impl MarkReviewedReceipt {
    pub fn total(&self) -> usize {
        self.marked_turns + self.marked_plan_events + self.marked_deployments
    }
}

pub async fn list_leads(pool: &Pool, query: LeadsQuery) -> Result<ActivityLeads, Error> {
    let now = Utc::now();
    let since = query
        .since
        .unwrap_or_else(|| now - Duration::days(DAILY_WINDOW_DAYS));
    let until = query.until.unwrap_or(now);
    let limit = query.limit.unwrap_or(DEFAULT_LEAD_LIMIT).clamp(1, 50);

    // Filter by time window first (hits timeline_turns_end_ts_idx) and use
    // timeline_turns.turn_ord (> 0 for follow-ups) instead of scanning all history.
    let followups_sql = format!(
        "WITH tenant_filter(scope) AS (VALUES($6::text)), scoped AS ({SCOPED_TURNS}),
         windowed AS (
            SELECT s.session_uuid, s.turn_id, s.repository, s.agent,
                   (s.turn_ord + 1)::BIGINT AS turn_number,
                   (SELECT count(*) FROM timeline_operations o
                    WHERE o.session_uuid = s.session_uuid AND o.turn_id = s.turn_id AND o.is_error) AS error_operation_count,
                   s.end_timestamp, left(s.preview, 320) AS preview, s.reviewed
            FROM scoped s
            WHERE NOT s.is_sidechain_turn
              AND s.end_timestamp >= $1 AND s.end_timestamp <= $2
              AND ($3::text IS NULL OR s.repository = $3)
              AND (NOT $4 OR NOT s.reviewed)
         )
         SELECT session_uuid, turn_id, repository, agent, turn_number, error_operation_count,
                end_timestamp, preview, reviewed
         FROM windowed
         WHERE turn_number > 1 OR error_operation_count > 0
         ORDER BY (error_operation_count > 0) DESC, end_timestamp DESC, session_uuid, turn_id
         LIMIT $5"
    );
    let user_followups = sqlx::query_as::<_, FollowupLead>(&followups_sql)
        .bind(since)
        .bind(until)
        .bind(&query.repository)
        .bind(query.only_unreviewed)
        .bind(limit)
        .bind(crate::tenant::current())
        .fetch_all(pool)
        .await?;

    let plan_changes = sqlx::query_as::<_, PlanChangeLead>(
        "SELECT e.node_id, e.id AS event_id, n.title AS node_title, n.repo_name AS repository,
                e.event_type, e.actor_kind, e.from_state, e.to_state, e.note, e.created_at,
                (rp.event_id IS NOT NULL) AS reviewed
         FROM plan_events e
         JOIN visible_plan_nodes($6) n ON n.id = e.node_id
         LEFT JOIN brain_reviewed_plan_events rp ON (rp.node_id, rp.event_id) = (e.node_id, e.id)
         WHERE e.created_at >= $1 AND e.created_at <= $2
           AND ($3::text IS NULL OR n.repo_name = $3)
           AND (NOT $4 OR rp.event_id IS NULL)
           AND e.event_type IN (
               'node_created', 'node_edited', 'node_state_changed', 'node_moved',
               'entry_added', 'entry_edited', 'entry_retired', 'question_reopened',
               'evidence_recorded', 'worker_claimed', 'plan_integrated',
               'plan_created', 'branch_created', 'authoring_changed',
               'phase_status_changed', 'plan_status_changed', 'plan_closed'
           )
         ORDER BY (e.actor_kind = 'user' OR e.event_type IN (
                      'entry_added', 'entry_edited', 'entry_retired', 'authoring_changed'
                  )) DESC,
                  e.created_at DESC, e.id DESC
         LIMIT $5",
    )
    .bind(since)
    .bind(until)
    .bind(&query.repository)
    .bind(query.only_unreviewed)
    .bind(limit)
    .bind(crate::tenant::current())
    .fetch_all(pool)
    .await?;

    let deployments = sqlx::query_as::<_, DeploymentLead>(
        "SELECT d.id, d.repo_name AS repository, d.revision, d.outcome, d.rework,
                d.deployed_at, d.failed_at, d.recovered_at, d.source_url,
                (rd.deployment_id IS NOT NULL) AS reviewed
         FROM dora_deployments d
         LEFT JOIN brain_reviewed_deployments rd ON rd.deployment_id = d.id
         WHERE d.deployed_at >= $1 AND d.deployed_at <= $2
           AND ($3::text IS NULL OR d.repo_name = $3)
           AND (NOT $4 OR rd.deployment_id IS NULL)
         ORDER BY (d.outcome = 'failed' OR COALESCE(d.rework, FALSE)) DESC,
                  d.deployed_at DESC, d.id DESC
         LIMIT $5",
    )
    .bind(since)
    .bind(until)
    .bind(&query.repository)
    .bind(query.only_unreviewed)
    .bind(limit)
    .fetch_all(pool)
    .await?;

    let mut open_inquiries = inquiries::list(
        pool,
        ListInquiriesQuery {
            repository: query.repository.clone(),
            status: Some(inquiries::InquiryStatus::Open),
            limit: Some(limit),
            ..Default::default()
        },
    )
    .await?;
    let investigating = inquiries::list(
        pool,
        ListInquiriesQuery {
            repository: query.repository,
            status: Some(inquiries::InquiryStatus::Investigating),
            limit: Some(limit),
            ..Default::default()
        },
    )
    .await?;
    open_inquiries.extend(investigating);
    open_inquiries.truncate(limit as usize);

    Ok(ActivityLeads {
        window_since: since,
        window_until: until,
        user_followups,
        plan_changes,
        deployments,
        open_inquiries,
    })
}

/// Ensure the singleton backfill cursor exists and return the next 14-day
/// historical slice (if any retained activity predates `oldest_covered_at`).
pub async fn backfill_status(pool: &Pool) -> Result<BackfillStatus, Error> {
    let default_start = Utc::now() - Duration::days(DAILY_WINDOW_DAYS);
    sqlx::query(
        "INSERT INTO brain_backfill_state (id, oldest_covered_at)
         VALUES (TRUE, $1)
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(default_start)
    .execute(pool)
    .await?;

    let (oldest_covered_at, mut completed_at): (DateTime<Utc>, Option<DateTime<Utc>>) =
        sqlx::query_as(
            "SELECT oldest_covered_at, completed_at FROM brain_backfill_state WHERE id = TRUE",
        )
        .fetch_one(pool)
        .await?;

    let earliest_activity_at = earliest_retained_activity(pool).await?;

    if completed_at.is_none()
        && earliest_activity_at.is_none_or(|earliest| oldest_covered_at <= earliest)
    {
        completed_at = sqlx::query_scalar(
            "UPDATE brain_backfill_state
                SET completed_at = NOW(), updated_at = NOW()
              WHERE id = TRUE
             RETURNING completed_at",
        )
        .fetch_one(pool)
        .await?;
    }

    let complete = completed_at.is_some();
    let (next_slice_since, next_slice_until) = if complete {
        (None, None)
    } else {
        let slice_until = oldest_covered_at;
        let raw_since = slice_until - Duration::days(BACKFILL_SLICE_DAYS);
        let slice_since = match earliest_activity_at {
            Some(earliest) if earliest > raw_since => earliest,
            _ => raw_since,
        };
        (Some(slice_since), Some(slice_until))
    };

    Ok(BackfillStatus {
        oldest_covered_at,
        earliest_activity_at,
        next_slice_since,
        next_slice_until,
        complete,
        completed_at,
    })
}

/// Move the historical backfill cursor backward to `covered_through`.
/// Never moves the cursor forward.
pub async fn advance_backfill_cursor(
    pool: &Pool,
    covered_through: DateTime<Utc>,
) -> Result<BackfillStatus, Error> {
    // Initialize if not yet created.
    let _ = backfill_status(pool).await?;
    sqlx::query(
        "UPDATE brain_backfill_state
            SET oldest_covered_at = LEAST(oldest_covered_at, $1),
                updated_at = NOW()
          WHERE id = TRUE",
    )
    .bind(covered_through)
    .execute(pool)
    .await?;
    backfill_status(pool).await
}

async fn earliest_retained_activity(pool: &Pool) -> Result<Option<DateTime<Utc>>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT LEAST(
            (SELECT MIN(t.end_timestamp) FROM timeline_turns t JOIN visible_sessions('personal') own USING(session_uuid)
              WHERE NOT t.is_sidechain_turn),
            (SELECT MIN(e.created_at) FROM plan_events e JOIN visible_plan_nodes('personal') n ON n.id = e.node_id),
            (SELECT MIN(deployed_at) FROM dora_deployments)
         )",
    )
    .fetch_one(pool)
    .await
}

pub async fn search_activity(
    pool: &Pool,
    query: ActivitySearchQuery,
) -> Result<ActivityPage<TurnSummary>, Error> {
    let offset = query.offset.unwrap_or(0);
    if offset < 0 {
        return Err(Error::Invalid("search offset must be nonnegative"));
    }
    let limit = query.limit.unwrap_or(DEFAULT_SEARCH_LIMIT).clamp(1, 100);
    let trimmed_q = query
        .query
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let include_reviewed = query
        .include_reviewed
        .unwrap_or(trimmed_q.is_some() || query.session_uuid.is_some());

    let sql = format!(
        "WITH term AS (SELECT websearch_to_tsquery('simple', $1) AS value),
         tenant_filter(scope) AS (VALUES($10::text)),
         turns AS NOT MATERIALIZED ({SCOPED_TURNS})
         SELECT t.session_uuid, t.turn_id, t.repository, t.agent, t.start_timestamp, t.end_timestamp,
                left(t.preview, 320) AS preview, t.archived, t.is_sidechain_turn, t.reviewed
         FROM turns t
         CROSS JOIN term
         WHERE ($2::boolean OR NOT t.reviewed)
           AND ($3::text IS NULL OR t.repository = $3)
           AND ($4::uuid IS NULL OR t.session_uuid = $4)
           AND ($5::text IS NULL OR t.agent = $5)
           AND ($6::timestamptz IS NULL OR t.end_timestamp >= $6)
           AND ($7::timestamptz IS NULL OR t.end_timestamp <= $7)
           AND ($1::text IS NULL
                OR (term.value IS NOT NULL AND (
                    (octet_length(t.markdown) <= 1000000 AND to_tsvector('simple', t.markdown) @@ term.value)
                    OR to_tsvector('simple', COALESCE(t.user_prompt_text, '')) @@ term.value
                    OR EXISTS (
                        SELECT 1 FROM timeline_items i
                        JOIN event_blocks b USING (session_uuid, byte_offset)
                        WHERE (i.session_uuid, i.turn_id) = (t.session_uuid, t.turn_id)
                          AND b.text IS NOT NULL
                          AND to_tsvector('simple', b.text) @@ term.value
                    )
                    OR EXISTS (
                        SELECT 1 FROM timeline_operations o
                        WHERE (o.session_uuid, o.turn_id) = (t.session_uuid, t.turn_id)
                          AND to_tsvector('simple', concat_ws(' ', o.name, o.result_content)) @@ term.value
                    )
                ))
                OR (term.value IS NULL AND strpos(lower(concat_ws(' ', t.preview, t.user_prompt_text)), lower($1)) > 0))
         ORDER BY t.end_timestamp DESC, t.session_uuid, t.turn_id
         LIMIT $8 OFFSET $9"
    );
    let mut items = sqlx::query_as::<_, TurnSummary>(&sql)
        .bind(trimmed_q)
        .bind(include_reviewed)
        .bind(query.repository)
        .bind(query.session_uuid)
        .bind(query.agent)
        .bind(query.since)
        .bind(query.until)
        .bind(limit + 1)
        .bind(offset)
        .bind(crate::tenant::current())
        .fetch_all(pool)
        .await?;
    let next_offset = (items.len() as i64 > limit).then_some(offset + limit);
    items.truncate(limit as usize);
    Ok(ActivityPage { items, next_offset })
}

#[derive(sqlx::FromRow)]
struct InputTurnRow {
    #[sqlx(flatten)]
    summary: TurnSummary,
    markdown: String,
}

#[derive(sqlx::FromRow)]
struct BlockPartRow {
    byte_offset: i64,
    ord: i32,
    part_start: i32,
    content: String,
}

pub async fn open_turn(pool: &Pool, query: OpenTurnQuery) -> Result<OpenedTurn, Error> {
    if query.offset < 0 {
        return Err(Error::Invalid("evidence offset must be nonnegative"));
    }
    let sql = format!(
        "WITH tenant_filter(scope) AS (VALUES($3::text)), turns AS NOT MATERIALIZED ({SCOPED_TURNS})
         SELECT session_uuid, turn_id, repository, agent, start_timestamp, end_timestamp,
                preview, archived, is_sidechain_turn, reviewed, markdown
         FROM turns
         WHERE session_uuid = $1 AND turn_id = $2"
    );
    let row = sqlx::query_as::<_, InputTurnRow>(&sql)
        .bind(query.session_uuid)
        .bind(query.turn_id)
        .bind(crate::tenant::current())
        .fetch_optional(pool)
        .await?
        .ok_or(Error::NotFound)?;

    let operations = sqlx::query_as::<_, TurnOperationSummary>(
        "SELECT operation_ord, name, operation_category, operation_type, is_error
         FROM timeline_operations
         WHERE session_uuid = $1 AND turn_id = $2
         ORDER BY operation_ord",
    )
    .bind(query.session_uuid)
    .bind(query.turn_id)
    .fetch_all(pool)
    .await?;

    let mut parts = if row.summary.archived {
        slice_digest(row.summary.key, &row.markdown, query.offset)
    } else {
        let blocks = load_turn_blocks(pool, row.summary.key, query.offset).await?;
        if blocks.is_empty() && query.offset == 0 {
            slice_digest(row.summary.key, &row.summary.preview, query.offset)
        } else {
            blocks
        }
    };
    let next_offset =
        (parts.len() > OPEN_TURN_PAGE_SIZE).then_some(query.offset + OPEN_TURN_PAGE_SIZE as i64);
    parts.truncate(OPEN_TURN_PAGE_SIZE);

    Ok(OpenedTurn {
        turn: row.summary,
        operations,
        parts,
        next_offset,
    })
}

pub async fn mark_reviewed(
    pool: &Pool,
    input: MarkReviewedInput,
    reflection_job_id: Option<i64>,
) -> Result<MarkReviewedReceipt, Error> {
    if input.turns.is_empty() && input.plan_events.is_empty() && input.deployments.is_empty() {
        return Err(Error::Invalid(
            "provide at least one turn, plan_event, or deployment to mark reviewed",
        ));
    }
    let mut tx = pool.begin().await?;
    let mut marked_turns = 0usize;
    for key in input.turns {
        let written = sqlx::query(
            "INSERT INTO brain_reviewed_turns
               (session_uuid, turn_id, end_timestamp, event_count, reflection_job_id)
             SELECT t.session_uuid, t.turn_id, t.end_timestamp, t.event_count, $3
             FROM timeline_turns t JOIN visible_sessions($4) own USING(session_uuid)
             WHERE (t.session_uuid, t.turn_id) = ($1, $2)
             ON CONFLICT (session_uuid, turn_id) DO UPDATE SET
               end_timestamp = EXCLUDED.end_timestamp,
               event_count = EXCLUDED.event_count,
               reviewed_at = NOW(),
               reflection_job_id = COALESCE(EXCLUDED.reflection_job_id, brain_reviewed_turns.reflection_job_id)",
        )
        .bind(key.session_uuid)
        .bind(key.turn_id)
        .bind(reflection_job_id)
        .bind(crate::tenant::current()).execute(&mut *tx)
        .await?;
        if written.rows_affected() == 0 {
            return Err(Error::NotFound);
        }
        marked_turns += 1;
    }

    let mut marked_plan_events = 0usize;
    for key in input.plan_events {
        let written = sqlx::query(
            "INSERT INTO brain_reviewed_plan_events (node_id, event_id, reflection_job_id)
             SELECT e.node_id, e.id, $3
             FROM plan_events e JOIN visible_plan_nodes($4) n ON n.id = e.node_id
             WHERE (e.node_id, e.id) = ($1, $2)
             ON CONFLICT (node_id, event_id) DO UPDATE SET
               reviewed_at = NOW(),
               reflection_job_id = COALESCE(EXCLUDED.reflection_job_id, brain_reviewed_plan_events.reflection_job_id)",
        )
        .bind(key.node_id)
        .bind(key.event_id)
        .bind(reflection_job_id)
        .bind(crate::tenant::current()).execute(&mut *tx)
        .await?;
        if written.rows_affected() == 0 {
            return Err(Error::NotFound);
        }
        marked_plan_events += 1;
    }

    let mut marked_deployments = 0usize;
    for deployment_id in input.deployments {
        let written = sqlx::query(
            "INSERT INTO brain_reviewed_deployments (deployment_id, reflection_job_id)
             SELECT d.id, $2
             FROM dora_deployments d
             WHERE d.id = $1
             ON CONFLICT (deployment_id) DO UPDATE SET
               reviewed_at = NOW(),
               reflection_job_id = COALESCE(EXCLUDED.reflection_job_id, brain_reviewed_deployments.reflection_job_id)",
        )
        .bind(deployment_id)
        .bind(reflection_job_id)
        .execute(&mut *tx)
        .await?;
        if written.rows_affected() == 0 {
            return Err(Error::NotFound);
        }
        marked_deployments += 1;
    }

    tx.commit().await?;
    Ok(MarkReviewedReceipt {
        marked_turns,
        marked_plan_events,
        marked_deployments,
    })
}

fn slice_digest(turn: TurnKey, text: &str, offset: i64) -> Vec<OpenedSourcePart> {
    let mut parts = Vec::new();
    let mut chars = text.chars();
    let skipped = offset.saturating_mul(i64::from(CHARACTERS_PER_PART));
    if skipped != 0 && chars.nth((skipped - 1) as usize).is_none() {
        return parts;
    }
    for part in 0..=OPEN_TURN_PAGE_SIZE {
        let content: String = (&mut chars).take(CHARACTERS_PER_PART as usize).collect();
        if content.is_empty() {
            break;
        }
        parts.push(OpenedSourcePart {
            locator: EvidenceSource::Turn {
                session_uuid: turn.session_uuid,
                turn_id: turn.turn_id,
            },
            character_offset: (skipped + part as i64 * i64::from(CHARACTERS_PER_PART)) as i32,
            content,
        });
    }
    parts
}

async fn load_turn_blocks(
    pool: &Pool,
    turn: TurnKey,
    offset: i64,
) -> Result<Vec<OpenedSourcePart>, sqlx::Error> {
    let sql = format!(
        "WITH offsets AS ({TURN_OFFSETS}), blocks AS (
            SELECT b.byte_offset, b.ord, b.content::text AS body
            FROM offsets o JOIN brain_canonical_blocks b
              ON b.session_uuid = $1 AND b.byte_offset = o.byte_offset
         )
         SELECT byte_offset, ord, part_start,
                substring(body FROM part_start + 1 FOR $3) AS content
         FROM blocks
         CROSS JOIN LATERAL generate_series(0, char_length(body) - 1, $3) part_start
         ORDER BY byte_offset, ord, part_start
         LIMIT $4 OFFSET $5"
    );
    let rows = sqlx::query_as::<_, BlockPartRow>(&sql)
        .bind(turn.session_uuid)
        .bind(turn.turn_id)
        .bind(CHARACTERS_PER_PART)
        .bind((OPEN_TURN_PAGE_SIZE + 1) as i64)
        .bind(offset)
        .fetch_all(pool)
        .await?;
    Ok(rows
        .into_iter()
        .map(|row| OpenedSourcePart {
            locator: EvidenceSource::Block {
                session_uuid: turn.session_uuid,
                byte_offset: row.byte_offset,
                block_ordinal: row.ord,
            },
            character_offset: row.part_start,
            content: row.content,
        })
        .collect())
}
