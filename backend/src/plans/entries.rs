use std::collections::HashSet;

use chrono::{DateTime, Utc};
use serde_json::json;
use sqlx::{PgConnection, Postgres, Transaction};
use uuid::Uuid;

use super::model::{
    BoundaryAttribution, CreateEntryInput, EditEntryInput, EntryKind, PlanActor, PlanBasisView,
    PlanEntryView, PlanNodeView,
};
use super::{
    bump_node_revision, insert_event, lock_visible_node, nodes, required_text, validate_actor,
    MAX_NOTE_CHARS,
};
use crate::db::Pool;

const MAX_ENTRY_TEXT_CHARS: usize = 4_000;

#[derive(sqlx::FromRow)]
pub(crate) struct EntryRow {
    pub id: Uuid,
    pub node_id: Uuid,
    pub position: i32,
    pub kind: String,
    pub text: String,
    pub rationale: Option<String>,
    pub source: Option<String>,
    pub attribution: Option<String>,
    pub provisional: bool,
    pub blocking: bool,
    pub answer_entry_id: Option<Uuid>,
    pub revision: i64,
    pub retired_at: Option<DateTime<Utc>>,
    pub superseded_by: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl EntryRow {
    pub(crate) fn into_view(self) -> anyhow::Result<PlanEntryView> {
        let attribution = self
            .attribution
            .as_deref()
            .map(BoundaryAttribution::parse)
            .transpose()?;
        Ok(PlanEntryView {
            id: self.id,
            node_id: self.node_id,
            position: self.position,
            kind: EntryKind::parse(&self.kind)?,
            text: self.text,
            rationale: self.rationale,
            source: self.source,
            attribution,
            provisional: self.provisional,
            blocking: self.blocking,
            answer_entry_id: self.answer_entry_id,
            revision: self.revision,
            retired_at: self.retired_at,
            superseded_by: self.superseded_by,
            created_at: self.created_at,
            updated_at: self.updated_at,
        })
    }
}

#[derive(sqlx::FromRow)]
struct BasisRow {
    entry_id: Uuid,
    node_id: Uuid,
    kind: String,
    text: String,
    recorded_revision: i64,
    current_revision: i64,
    retired: bool,
}

pub async fn add_entry(
    pool: &Pool,
    node_id: Uuid,
    input: CreateEntryInput,
    actor: &PlanActor,
) -> anyhow::Result<PlanEntryView> {
    validate_actor(actor)?;
    let mut tx = pool.begin().await?;
    let entry = add_entry_in_tx(&mut tx, node_id, input, actor).await?;
    tx.commit().await?;
    Ok(entry)
}

pub(crate) async fn add_entry_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    node_id: Uuid,
    input: CreateEntryInput,
    actor: &PlanActor,
) -> anyhow::Result<PlanEntryView> {
    let _node = lock_visible_node(tx, node_id).await?;
    let text = required_text(&input.text, "entry text", MAX_ENTRY_TEXT_CHARS)?;
    let rationale = clean_optional_text(
        input.rationale.as_deref(),
        "rationale",
        MAX_ENTRY_TEXT_CHARS,
    )?;
    let source = clean_optional_text(input.source.as_deref(), "source", MAX_NOTE_CHARS)?;

    let attribution = match input.kind {
        EntryKind::Boundary => {
            let attr = input.attribution.ok_or_else(|| {
                anyhow::anyhow!(
                    "boundary entries require --attribution (user_requirement, user_correction, or agent_proposal)"
                )
            })?;
            Some(attr)
        }
        _ => {
            anyhow::ensure!(
                input.attribution.is_none(),
                "attribution is only valid on boundary entries"
            );
            None
        }
    };

    let provisional = match input.kind {
        EntryKind::Decision => input.provisional.unwrap_or(false),
        _ => {
            anyhow::ensure!(
                !input.provisional.unwrap_or(false),
                "provisional is only valid on decision entries"
            );
            false
        }
    };

    let blocking = match input.kind {
        EntryKind::Question => input.blocking.unwrap_or(true),
        _ => {
            anyhow::ensure!(
                input.blocking.is_none(),
                "blocking is only valid on question entries"
            );
            false
        }
    };

    let position: i32 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(position), 0)::INT + 1 FROM plan_entries WHERE node_id = $1",
    )
    .bind(node_id)
    .fetch_one(&mut **tx)
    .await?;

    let entry_id = Uuid::new_v4();
    let row: EntryRow = sqlx::query_as(
        "INSERT INTO plan_entries \
             (id, node_id, position, kind, text, rationale, source, attribution, \
              provisional, blocking, revision, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, 1, NOW(), NOW()) \
         RETURNING id, node_id, position, kind, text, rationale, source, attribution, \
                   provisional, blocking, answer_entry_id, revision, retired_at, \
                   superseded_by, created_at, updated_at",
    )
    .bind(entry_id)
    .bind(node_id)
    .bind(position)
    .bind(input.kind.as_str())
    .bind(&text)
    .bind(rationale.as_deref())
    .bind(source.as_deref())
    .bind(attribution.map(BoundaryAttribution::as_str))
    .bind(provisional)
    .bind(blocking)
    .fetch_one(&mut **tx)
    .await?;

    let node_rev = bump_node_revision(tx, node_id).await?;
    insert_event(
        tx,
        node_id,
        "entry_added",
        actor,
        None,
        None,
        None,
        None,
        None,
        Some(node_rev),
        Some(json!({
            "entry_id": entry_id,
            "kind": input.kind.as_str(),
            "text": text,
        })),
    )
    .await?;

    row.into_view()
}

pub async fn edit_entry(
    pool: &Pool,
    entry_id: Uuid,
    input: EditEntryInput,
    actor: &PlanActor,
) -> anyhow::Result<PlanEntryView> {
    validate_actor(actor)?;
    let mut tx = pool.begin().await?;
    let entry = edit_entry_in_tx(&mut tx, entry_id, input, actor).await?;
    tx.commit().await?;
    Ok(entry)
}

pub(crate) async fn edit_entry_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    entry_id: Uuid,
    input: EditEntryInput,
    actor: &PlanActor,
) -> anyhow::Result<PlanEntryView> {
    let current = load_entry_for_update(tx, entry_id).await?;
    let node = lock_visible_node(tx, current.node_id).await?;
    anyhow::ensure!(
        current.retired_at.is_none(),
        "entry {entry_id} is retired and cannot be edited"
    );

    let kind = EntryKind::parse(&current.kind)?;
    anyhow::ensure!(
        !(input.reopen && input.answer_entry_id.is_some()),
        "cannot specify both answer_entry_id and reopen"
    );

    let fields = resolve_edited_entry_fields(tx, &current, kind, &node.repo_name, &input).await?;

    let updated: EntryRow = sqlx::query_as(
        "UPDATE plan_entries \
            SET text = $2, \
                rationale = $3, \
                source = $4, \
                attribution = $5, \
                provisional = $6, \
                blocking = $7, \
                answer_entry_id = $8, \
                revision = $9, \
                updated_at = NOW() \
          WHERE id = $1 \
          RETURNING id, node_id, position, kind, text, rationale, source, attribution, \
                    provisional, blocking, answer_entry_id, revision, retired_at, \
                    superseded_by, created_at, updated_at",
    )
    .bind(entry_id)
    .bind(&fields.text)
    .bind(fields.rationale.as_deref())
    .bind(fields.source.as_deref())
    .bind(fields.attribution.as_deref())
    .bind(fields.provisional)
    .bind(fields.blocking)
    .bind(fields.answer_entry_id)
    .bind(fields.revision)
    .fetch_one(&mut **tx)
    .await?;

    let reopened_question_ids = if kind == EntryKind::Decision && fields.provisional {
        reopen_questions_answered_by(tx, entry_id, "answer decision marked provisional", actor)
            .await?
    } else {
        Vec::new()
    };

    let node_rev = bump_node_revision(tx, current.node_id).await?;
    insert_event(
        tx,
        current.node_id,
        "entry_edited",
        actor,
        None,
        None,
        None,
        None,
        None,
        Some(node_rev),
        Some(json!({
            "entry_id": entry_id,
            "entry_revision": fields.revision,
            "substantive_change": fields.substantive_change,
            "answer_entry_id": fields.answer_entry_id,
            "reopened": input.reopen,
            "reopened_question_ids": reopened_question_ids,
        })),
    )
    .await?;

    updated.into_view()
}

struct EditedEntryFields {
    text: String,
    rationale: Option<String>,
    source: Option<String>,
    attribution: Option<String>,
    provisional: bool,
    blocking: bool,
    answer_entry_id: Option<Uuid>,
    substantive_change: bool,
    revision: i64,
}

async fn load_entry_for_update(
    tx: &mut Transaction<'_, Postgres>,
    entry_id: Uuid,
) -> anyhow::Result<EntryRow> {
    sqlx::query_as(
        "SELECT id, node_id, position, kind, text, rationale, source, attribution, \
                provisional, blocking, answer_entry_id, revision, retired_at, \
                superseded_by, created_at, updated_at \
           FROM plan_entries \
          WHERE id = $1 FOR UPDATE",
    )
    .bind(entry_id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| anyhow::anyhow!("plan entry not found: {entry_id}"))
}

async fn resolve_edited_entry_fields(
    tx: &mut Transaction<'_, Postgres>,
    current: &EntryRow,
    kind: EntryKind,
    repo_name: &str,
    input: &EditEntryInput,
) -> anyhow::Result<EditedEntryFields> {
    let text = match input.text.as_deref() {
        Some(val) => required_text(val, "entry text", MAX_ENTRY_TEXT_CHARS)?,
        None => current.text.clone(),
    };
    let rationale = match input.rationale.as_deref() {
        Some(val) => clean_optional_text(Some(val), "rationale", MAX_ENTRY_TEXT_CHARS)?,
        None => current.rationale.clone(),
    };
    let source = match input.source.as_deref() {
        Some(val) => clean_optional_text(Some(val), "source", MAX_NOTE_CHARS)?,
        None => current.source.clone(),
    };

    let attribution = match input.attribution {
        Some(attr) => {
            anyhow::ensure!(
                kind == EntryKind::Boundary,
                "attribution is only valid on boundary entries"
            );
            Some(attr.as_str().to_string())
        }
        None => current.attribution.clone(),
    };

    let provisional = match input.provisional {
        Some(flag) => {
            anyhow::ensure!(
                kind == EntryKind::Decision,
                "provisional is only valid on decision entries"
            );
            flag
        }
        None => current.provisional,
    };

    let blocking = match input.blocking {
        Some(flag) => {
            anyhow::ensure!(
                kind == EntryKind::Question,
                "blocking is only valid on question entries"
            );
            flag
        }
        None => current.blocking,
    };

    let answer_entry_id = resolve_answer_entry_id(tx, current, kind, repo_name, input).await?;

    // Substantive edits bump plan_entries.revision so plan_node_basis marks slices stale.
    let substantive_change = text != current.text
        || rationale != current.rationale
        || attribution != current.attribution
        || provisional != current.provisional;
    let revision = if substantive_change {
        current.revision + 1
    } else {
        current.revision
    };

    Ok(EditedEntryFields {
        text,
        rationale,
        source,
        attribution,
        provisional,
        blocking,
        answer_entry_id,
        substantive_change,
        revision,
    })
}

async fn resolve_answer_entry_id(
    tx: &mut Transaction<'_, Postgres>,
    current: &EntryRow,
    kind: EntryKind,
    repo_name: &str,
    input: &EditEntryInput,
) -> anyhow::Result<Option<Uuid>> {
    if input.reopen {
        anyhow::ensure!(
            kind == EntryKind::Question,
            "reopen is only valid on question entries"
        );
        return Ok(None);
    }
    let Some(answer_id) = input.answer_entry_id else {
        return Ok(current.answer_entry_id);
    };
    anyhow::ensure!(
        kind == EntryKind::Question,
        "answer_entry_id is only valid on question entries"
    );
    anyhow::ensure!(answer_id != current.id, "a question cannot answer itself");
    let answer_row: Option<(String, bool, Option<DateTime<Utc>>, String)> = sqlx::query_as(
        "SELECT e.kind, e.provisional, e.retired_at, n.repo_name \
           FROM plan_entries e \
           JOIN visible_plan_nodes($2) n ON n.id = e.node_id \
          WHERE e.id = $1",
    )
    .bind(answer_id)
    .bind(crate::tenant::current())
    .fetch_optional(&mut **tx)
    .await?;
    let (ans_kind, ans_provisional, ans_retired, ans_repo) = answer_row
        .ok_or_else(|| anyhow::anyhow!("answer decision entry not found: {answer_id}"))?;
    anyhow::ensure!(
        ans_repo == repo_name,
        "answer decision entry must belong to the same repository"
    );
    anyhow::ensure!(
        ans_kind == "decision",
        "question answer must reference a decision entry (found '{ans_kind}')"
    );
    anyhow::ensure!(
        ans_retired.is_none(),
        "question answer cannot reference a retired decision"
    );
    anyhow::ensure!(
        !ans_provisional,
        "question answer cannot reference a provisional decision; finalize the decision first"
    );
    Ok(Some(answer_id))
}

pub async fn retire_entry(
    pool: &Pool,
    entry_id: Uuid,
    superseded_by: Option<Uuid>,
    actor: &PlanActor,
) -> anyhow::Result<PlanEntryView> {
    validate_actor(actor)?;
    let mut tx = pool.begin().await?;
    let entry = retire_entry_in_tx(&mut tx, entry_id, superseded_by, actor).await?;
    tx.commit().await?;
    Ok(entry)
}

pub(crate) async fn retire_entry_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    entry_id: Uuid,
    superseded_by: Option<Uuid>,
    actor: &PlanActor,
) -> anyhow::Result<PlanEntryView> {
    let current = load_entry_for_update(tx, entry_id).await?;

    let node = lock_visible_node(tx, current.node_id).await?;
    anyhow::ensure!(
        current.retired_at.is_none(),
        "entry {entry_id} is already retired"
    );

    if let Some(sup_id) = superseded_by {
        anyhow::ensure!(sup_id != entry_id, "an entry cannot supersede itself");
        let sup_row: Option<(Option<DateTime<Utc>>, String)> = sqlx::query_as(
            "SELECT e.retired_at, n.repo_name \
               FROM plan_entries e \
               JOIN visible_plan_nodes($2) n ON n.id = e.node_id \
              WHERE e.id = $1",
        )
        .bind(sup_id)
        .bind(crate::tenant::current())
        .fetch_optional(&mut **tx)
        .await?;
        let (sup_retired, sup_repo) =
            sup_row.ok_or_else(|| anyhow::anyhow!("superseding entry not found: {sup_id}"))?;
        anyhow::ensure!(
            sup_repo == node.repo_name,
            "superseding entry must belong to the same repository"
        );
        anyhow::ensure!(
            sup_retired.is_none(),
            "superseding entry cannot already be retired"
        );
    }

    let updated: EntryRow = sqlx::query_as(
        "UPDATE plan_entries \
            SET retired_at = NOW(), \
                superseded_by = $2, \
                updated_at = NOW() \
          WHERE id = $1 \
          RETURNING id, node_id, position, kind, text, rationale, source, attribution, \
                    provisional, blocking, answer_entry_id, revision, retired_at, \
                    superseded_by, created_at, updated_at",
    )
    .bind(entry_id)
    .bind(superseded_by)
    .fetch_one(&mut **tx)
    .await?;

    let reopened_question_ids = if current.kind == "decision" {
        reopen_questions_answered_by(tx, entry_id, "answer decision retired", actor).await?
    } else {
        Vec::new()
    };

    let node_rev = bump_node_revision(tx, current.node_id).await?;
    insert_event(
        tx,
        current.node_id,
        "entry_retired",
        actor,
        None,
        None,
        None,
        None,
        None,
        Some(node_rev),
        Some(json!({
            "entry_id": entry_id,
            "superseded_by": superseded_by,
            "reopened_question_ids": reopened_question_ids,
        })),
    )
    .await?;

    updated.into_view()
}

async fn reopen_questions_answered_by(
    tx: &mut Transaction<'_, Postgres>,
    decision_id: Uuid,
    reason: &str,
    actor: &PlanActor,
) -> anyhow::Result<Vec<Uuid>> {
    let reopened: Vec<(Uuid, Uuid, i64)> = sqlx::query_as(
        "UPDATE plan_entries \
            SET answer_entry_id = NULL, \
                revision = revision + 1, \
                updated_at = NOW() \
          WHERE answer_entry_id = $1 \
            AND kind = 'question' \
            AND retired_at IS NULL \
          RETURNING id, node_id, revision",
    )
    .bind(decision_id)
    .fetch_all(&mut **tx)
    .await?;

    let mut reopened_ids = Vec::with_capacity(reopened.len());
    for (question_id, question_node_id, entry_rev) in reopened {
        reopened_ids.push(question_id);
        let node_rev = bump_node_revision(tx, question_node_id).await?;
        insert_event(
            tx,
            question_node_id,
            "question_reopened",
            actor,
            None,
            None,
            Some(reason),
            None,
            None,
            Some(node_rev),
            Some(json!({
                "entry_id": question_id,
                "entry_revision": entry_rev,
                "former_answer_entry_id": decision_id,
            })),
        )
        .await?;
    }
    Ok(reopened_ids)
}

pub async fn set_basis(
    pool: &Pool,
    node_id: Uuid,
    entry_ids: Vec<Uuid>,
    actor: &PlanActor,
) -> anyhow::Result<PlanNodeView> {
    validate_actor(actor)?;
    let mut tx = pool.begin().await?;
    set_basis_in_tx(&mut tx, node_id, &entry_ids, actor).await?;
    tx.commit().await?;
    nodes::get_node(pool, node_id).await
}

pub(crate) async fn set_basis_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    node_id: Uuid,
    entry_ids: &[Uuid],
    actor: &PlanActor,
) -> anyhow::Result<()> {
    let node = lock_visible_node(tx, node_id).await?;

    let mut seen = HashSet::new();
    let unique_ids: Vec<Uuid> = entry_ids
        .iter()
        .copied()
        .filter(|id| seen.insert(*id))
        .collect();

    let mut resolved: Vec<(Uuid, i64)> = Vec::with_capacity(unique_ids.len());
    if !unique_ids.is_empty() {
        let rows: Vec<(Uuid, i64, Option<DateTime<Utc>>, String)> = sqlx::query_as(
            "SELECT e.id, e.revision, e.retired_at, n.repo_name \
               FROM plan_entries e \
               JOIN visible_plan_nodes($2) n ON n.id = e.node_id \
              WHERE e.id = ANY($1)",
        )
        .bind(&unique_ids)
        .bind(crate::tenant::current())
        .fetch_all(&mut **tx)
        .await?;

        anyhow::ensure!(
            rows.len() == unique_ids.len(),
            "one or more basis entry IDs were not found"
        );
        for (eid, rev, retired_at, entry_repo) in rows {
            anyhow::ensure!(
                entry_repo == node.repo_name,
                "basis entry {eid} belongs to a different repository"
            );
            anyhow::ensure!(
                retired_at.is_none(),
                "basis entry {eid} is retired and cannot be added to basis"
            );
            resolved.push((eid, rev));
        }
    }

    sqlx::query("DELETE FROM plan_node_basis WHERE node_id = $1")
        .bind(node_id)
        .execute(&mut **tx)
        .await?;

    for (eid, rev) in &resolved {
        sqlx::query(
            "INSERT INTO plan_node_basis (node_id, entry_id, entry_revision) \
             VALUES ($1, $2, $3)",
        )
        .bind(node_id)
        .bind(eid)
        .bind(rev)
        .execute(&mut **tx)
        .await?;
    }

    let node_rev = bump_node_revision(tx, node_id).await?;
    insert_event(
        tx,
        node_id,
        "basis_updated",
        actor,
        None,
        None,
        None,
        None,
        None,
        Some(node_rev),
        Some(json!({ "entry_ids": unique_ids })),
    )
    .await?;

    Ok(())
}

pub(crate) async fn load_entries(
    connection: &mut PgConnection,
    node_id: Uuid,
) -> anyhow::Result<Vec<PlanEntryView>> {
    let rows: Vec<EntryRow> = sqlx::query_as(
        "SELECT id, node_id, position, kind, text, rationale, source, attribution, \
                provisional, blocking, answer_entry_id, revision, retired_at, \
                superseded_by, created_at, updated_at \
           FROM plan_entries \
          WHERE node_id = $1 \
          ORDER BY position, id",
    )
    .bind(node_id)
    .fetch_all(connection)
    .await?;
    rows.into_iter().map(EntryRow::into_view).collect()
}

pub(crate) async fn load_inherited_entries_for_nodes(
    connection: &mut PgConnection,
    node_ids: &[Uuid],
) -> anyhow::Result<Vec<PlanEntryView>> {
    if node_ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows: Vec<EntryRow> = sqlx::query_as(
        "SELECT id, node_id, position, kind, text, rationale, source, attribution, \
                provisional, blocking, answer_entry_id, revision, retired_at, \
                superseded_by, created_at, updated_at \
           FROM plan_entries \
          WHERE node_id = ANY($1) \
            AND retired_at IS NULL \
            AND ( \
                kind IN ('boundary', 'decision') \
                OR (kind = 'question' AND answer_entry_id IS NULL) \
            ) \
          ORDER BY node_id, position, id",
    )
    .bind(node_ids)
    .fetch_all(connection)
    .await?;
    rows.into_iter().map(EntryRow::into_view).collect()
}

pub(crate) async fn load_basis(
    connection: &mut PgConnection,
    node_id: Uuid,
) -> anyhow::Result<Vec<PlanBasisView>> {
    let rows: Vec<BasisRow> = sqlx::query_as(
        "SELECT b.entry_id, e.node_id, e.kind, e.text, \
                b.entry_revision AS recorded_revision, \
                e.revision AS current_revision, \
                (e.retired_at IS NOT NULL) AS retired \
           FROM plan_node_basis b \
           JOIN plan_entries e ON e.id = b.entry_id \
          WHERE b.node_id = $1 \
          ORDER BY e.position, b.entry_id",
    )
    .bind(node_id)
    .fetch_all(connection)
    .await?;
    rows.into_iter()
        .map(|row| {
            let stale = row.retired || row.current_revision > row.recorded_revision;
            Ok(PlanBasisView {
                entry_id: row.entry_id,
                node_id: row.node_id,
                kind: EntryKind::parse(&row.kind)?,
                text: row.text,
                recorded_revision: row.recorded_revision,
                current_revision: row.current_revision,
                retired: row.retired,
                stale,
            })
        })
        .collect()
}

fn clean_optional_text(
    raw: Option<&str>,
    label: &str,
    max_chars: usize,
) -> anyhow::Result<Option<String>> {
    match raw.map(str::trim) {
        None | Some("") => Ok(None),
        Some(value) => Ok(Some(required_text(value, label, max_chars)?)),
    }
}
