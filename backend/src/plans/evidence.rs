use serde_json::{json, Map, Value};
use sqlx::{PgConnection, Postgres, Transaction};
use uuid::Uuid;

use super::model::{PlanActor, PlanEvidenceView, RecordEvidenceInput};
use super::{insert_event, lock_visible_node, required_text, validate_actor, MAX_NOTE_CHARS};
use crate::db::Pool;

pub async fn record_evidence(
    pool: &Pool,
    node_id: Uuid,
    input: RecordEvidenceInput,
    actor: &PlanActor,
) -> anyhow::Result<PlanEvidenceView> {
    validate_actor(actor)?;
    let mut tx = pool.begin().await?;
    let ev = record_evidence_in_tx(&mut tx, node_id, input, actor).await?;
    tx.commit().await?;
    Ok(ev)
}

pub(crate) async fn record_evidence_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    node_id: Uuid,
    input: RecordEvidenceInput,
    actor: &PlanActor,
) -> anyhow::Result<PlanEvidenceView> {
    let observation = required_text(&input.observation, "evidence observation", 4_000)?;
    let reference = input
        .reference
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| required_text(s, "evidence reference", MAX_NOTE_CHARS))
        .transpose()?;

    let node = lock_visible_node(tx, node_id).await?;

    let anc_rows: Vec<(Uuid, i64)> = sqlx::query_as(
        "WITH RECURSIVE anc AS ( \
             SELECT id, parent_id, revision, ARRAY[id] AS path \
               FROM plan_nodes WHERE id = $1 \
             UNION ALL \
             SELECT p.id, p.parent_id, p.revision, a.path || p.id \
               FROM anc a JOIN plan_nodes p ON p.id = a.parent_id \
              WHERE NOT (p.id = ANY(a.path)) \
         ) \
         SELECT id, revision FROM anc WHERE id <> $1",
    )
    .bind(node_id)
    .fetch_all(&mut **tx)
    .await?;

    let mut anc_map = Map::new();
    for (anc_id, anc_rev) in anc_rows {
        anc_map.insert(anc_id.to_string(), Value::from(anc_rev));
    }
    let ancestor_revisions = Value::Object(anc_map);

    let evidence_id = Uuid::new_v4();
    let view: PlanEvidenceView = sqlx::query_as(
        "INSERT INTO plan_evidence \
             (id, node_id, observation, reference, node_revision, ancestor_revisions, \
              actor_kind, pty_session_id, agent_session_uuid, created_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, NOW()) \
         RETURNING id, node_id, observation, reference, node_revision, ancestor_revisions, \
                   actor_kind, pty_session_id, agent_session_uuid, created_at",
    )
    .bind(evidence_id)
    .bind(node_id)
    .bind(&observation)
    .bind(reference.as_deref())
    .bind(node.revision)
    .bind(&ancestor_revisions)
    .bind(&actor.kind)
    .bind(actor.pty_session_id)
    .bind(actor.agent_session_uuid)
    .fetch_one(&mut **tx)
    .await?;

    insert_event(
        tx,
        node_id,
        "evidence_recorded",
        actor,
        None,
        None,
        Some(&observation),
        None,
        None,
        Some(node.revision),
        Some(json!({
            "evidence_id": evidence_id,
            "reference": reference,
            "ancestor_revisions": ancestor_revisions,
        })),
    )
    .await?;

    Ok(view)
}

pub(crate) async fn load_evidence(
    connection: &mut PgConnection,
    node_id: Uuid,
) -> anyhow::Result<Vec<PlanEvidenceView>> {
    Ok(sqlx::query_as(
        "SELECT id, node_id, observation, reference, node_revision, ancestor_revisions, \
                actor_kind, pty_session_id, agent_session_uuid, created_at \
           FROM plan_evidence \
          WHERE node_id = $1 \
          ORDER BY created_at DESC, id DESC",
    )
    .bind(node_id)
    .fetch_all(connection)
    .await?)
}
