//! Move existing phase identities between two plans. Historical session
//! attachments and events stay with the plan in which the work took place.
use std::collections::HashSet;

use anyhow::ensure;
use serde_json::{json, Value};
use sqlx::{types::Json, Postgres, Transaction};
use uuid::Uuid;

use super::{patch, phases, validate_actor, PhaseReference, PlanActor, PlanRow, PLAN_COLUMNS};
use crate::db::Pool;

pub(crate) async fn rollover(
    pool: &Pool,
    repo: &str,
    from: Uuid,
    to: Uuid,
    phases: &[PhaseReference],
    revision: Option<i64>,
    actor: &PlanActor,
) -> anyhow::Result<Value> {
    validate_actor(actor)?;
    ensure!(from != to, "choose a different destination plan");
    ensure!(!phases.is_empty(), "select at least one phase");
    let mut tx = pool.begin().await?;
    // Opposite transfers take the same locks in the same order. Plan edits
    // and assignment claims also lock the owning plan.
    let rows: Vec<PlanRow> = sqlx::query_as(&format!(
        "SELECT {PLAN_COLUMNS} FROM plans WHERE id IN ($1,$2) AND repo_name=$3
         AND owner_visible(coalesce(created_by_pty_id,tenant_root('personal')),$4)
         ORDER BY id FOR UPDATE"
    ))
    .bind(from)
    .bind(to)
    .bind(repo)
    .bind(crate::tenant::current())
    .fetch_all(&mut *tx)
    .await?;
    ensure!(
        rows.len() == 2,
        "both plans must exist in this repository and tenant"
    );
    let (source, target) = if rows[0].id == from {
        (&rows[0], &rows[1])
    } else {
        (&rows[1], &rows[0])
    };
    for row in &rows {
        ensure!(
            matches!(row.status.as_str(), "active" | "paused"),
            "plan is closed: {}",
            row.title
        );
    }
    let (mut src, src_managed) = patch::read_authoring(&mut tx, from, &source.guidance).await?;
    let (mut dst, dst_managed) = patch::read_authoring(&mut tx, to, &target.guidance).await?;
    if let Some(expected) = revision {
        patch::check_revision(expected, src.revision)?;
    }

    let moved = move_phases(&mut tx, from, to, phases).await?;
    let ids: HashSet<_> = moved.iter().map(|p| p.id).collect();
    for &id in &ids {
        if let Some(mut details) = src.document.phases.remove(&id) {
            for evidence in &mut details.evidence {
                evidence.observed_plan_id.get_or_insert(from);
            }
            dst.document.phases.insert(id, details);
        }
    }
    for (workspace, links) in &mut src.document.diagrams {
        for link in links.extract_if(.., |link| ids.contains(&link.phase_id)) {
            dst.document
                .diagrams
                .entry(*workspace)
                .or_default()
                .push(link);
        }
    }
    let note = format!(
        "Rolled {} phase(s) from {} to {}",
        moved.len(),
        source.title,
        target.title
    );
    let changes = moved
        .iter()
        .map(|p| {
            json!({
                "op":"rollover", "id":p.id, "title":p.title,
                "before":p.from_position, "after":p.position
            })
        })
        .collect::<Vec<_>>();
    for (row, view, managed) in [(source, src, src_managed), (target, dst, dst_managed)] {
        let doc = &view.document;
        patch::validate_document(&mut tx, row, doc)
            .await
            .map_err(|err| {
                anyhow::anyhow!(
                    "{}: {err}. Move linked phases together or resolve the reference first",
                    row.title
                )
            })?;
        let store = managed || !doc.phases.is_empty() || !doc.diagrams.is_empty();
        sqlx::query(
            "UPDATE plans SET authoring=$2, authoring_revision=authoring_revision+1,
             revision=revision+1, updated_at=now() WHERE id=$1",
        )
        .bind(row.id)
        .bind(store.then_some(Json(doc)))
        .execute(&mut *tx)
        .await?;
        patch::record_change(
            &mut tx,
            row.id,
            view.revision + 1,
            actor,
            "pty",
            Some(&note),
            json!({"from":from,"to":to,"changes":changes}),
        )
        .await?;
    }
    tx.commit().await?;
    Ok(json!({"from":from,"to":to,"destination":target.title,"status":target.status,"moved":moved}))
}

#[derive(sqlx::FromRow, serde::Serialize)]
struct MovedPhase {
    id: Uuid,
    from_position: i32,
    position: i32,
    title: String,
    status: String,
    assigned_role: Option<String>,
    size: Option<String>,
    #[serde(skip)]
    anchored: bool,
}

async fn move_phases(
    tx: &mut Transaction<'_, Postgres>,
    from: Uuid,
    to: Uuid,
    phases: &[PhaseReference],
) -> anyhow::Result<Vec<MovedPhase>> {
    let mut ids = Vec::with_capacity(phases.len());
    let mut selected = HashSet::new();
    // Resolve all positions before moving anything, including mixed numbers and IDs.
    for phase in phases {
        let id = phase.resolve(tx, from).await?;
        ensure!(selected.insert(id), "phase selected twice: {phase}");
        ids.push(id);
    }
    let moved: Vec<MovedPhase> = sqlx::query_as(
        "SELECT f.id,f.position AS from_position,f.title,f.status,f.assigned_role,f.size,
                (base.last + selected.n)::int AS position,
                EXISTS(SELECT FROM plan_branch_anchors WHERE parent_phase_id=f.id) AS anchored
           FROM unnest($1::uuid[]) WITH ORDINALITY AS selected(id,n)
           JOIN plan_phases f ON f.id=selected.id
           CROSS JOIN (SELECT coalesce(max(position),0) AS last
                       FROM plan_phases WHERE plan_id=$3) base
          WHERE f.plan_id=$2 AND f.retired_at IS NULL ORDER BY selected.n FOR UPDATE OF f",
    )
    .bind(&ids)
    .bind(from)
    .bind(to)
    .fetch_all(&mut **tx)
    .await?;
    ensure!(
        moved.len() == ids.len(),
        "a selected phase is missing or retired in the source plan"
    );
    for phase in &moved {
        ensure!(
            !matches!(phase.status.as_str(), "completed" | "skipped"),
            "phase {} is {}",
            phase.from_position,
            phase.status
        );
        ensure!(
            !phase.anchored,
            "phase {} anchors a branch and must stay in its plan",
            phase.from_position
        );
        phases::ensure_idle(tx, phase.id)
            .await
            .map_err(|e| anyhow::anyhow!("phase {}: {e}", phase.from_position))?;
    }
    sqlx::query("SET CONSTRAINTS plan_phases_plan_position_key DEFERRED")
        .execute(&mut **tx)
        .await?;
    sqlx::query(
        "UPDATE plan_phases f SET plan_id=$1,position=m.n,updated_at=now()
                  FROM unnest($2::uuid[],$3::int[]) AS m(id,n) WHERE f.id=m.id",
    )
    .bind(to)
    .bind(ids)
    .bind(moved.iter().map(|p| p.position).collect::<Vec<_>>())
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "WITH numbered AS (
            SELECT id, row_number() OVER (ORDER BY position)::integer AS n
            FROM plan_phases WHERE plan_id=$1
         ) UPDATE plan_phases f SET position=n FROM numbered
           WHERE f.id=numbered.id AND f.position<>n",
    )
    .bind(from)
    .execute(&mut **tx)
    .await?;
    Ok(moved)
}
