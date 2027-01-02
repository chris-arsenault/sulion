use std::collections::{BTreeMap, HashSet};

use uuid::Uuid;

use super::model::{CreateNodeInput, PatchOperation, PlanActor, PlanPatchInput, PlanPatchResult};
use super::{dependencies, entries, evidence, nodes, validate_actor};
use crate::db::Pool;

/// Apply a batch of plan mutations atomically in a single Postgres transaction.
/// If any operation fails (revision conflict, cycle, invalid reference, etc.),
/// the entire transaction rolls back cleanly.
pub async fn apply_patch(
    pool: &Pool,
    repo_name: &str,
    input: PlanPatchInput,
    actor: &PlanActor,
) -> anyhow::Result<PlanPatchResult> {
    validate_actor(actor)?;
    anyhow::ensure!(
        !input.operations.is_empty(),
        "plan patch requires at least one operation"
    );

    let mut tx = pool.begin().await?;
    let mut state = PatchState {
        repo_name,
        patch_reason: input.reason,
        actor,
        created_node_ids: BTreeMap::new(),
        touched_order: Vec::new(),
        touched_seen: HashSet::new(),
    };

    let applied = input.operations.len();
    for op in input.operations {
        state.apply_operation(&mut tx, op).await?;
    }

    tx.commit().await?;

    let mut hydrated = Vec::with_capacity(state.touched_order.len());
    for id in &state.touched_order {
        hydrated.push(nodes::get_node(pool, *id).await?);
    }

    Ok(PlanPatchResult {
        applied,
        created_node_ids: state.created_node_ids,
        touched_node_ids: state.touched_order,
        nodes: hydrated,
    })
}

struct PatchState<'a> {
    repo_name: &'a str,
    patch_reason: Option<String>,
    actor: &'a PlanActor,
    created_node_ids: BTreeMap<String, Uuid>,
    touched_order: Vec<Uuid>,
    touched_seen: HashSet<Uuid>,
}

impl PatchState<'_> {
    fn record_touched(&mut self, id: Uuid) {
        if self.touched_seen.insert(id) {
            self.touched_order.push(id);
        }
    }

    async fn apply_operation(
        &mut self,
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        op: PatchOperation,
    ) -> anyhow::Result<()> {
        match op {
            op @ PatchOperation::CreateNode { .. } => self.apply_create_node(tx, op).await?,
            PatchOperation::EditNode { node_id, mut input } => {
                verify_node_repo(tx, node_id, self.repo_name).await?;
                if input.note.is_none() {
                    input.note = self.patch_reason.clone();
                }
                nodes::edit_node_in_tx(tx, node_id, input, self.actor).await?;
                self.record_touched(node_id);
            }
            PatchOperation::MoveNode { node_id, mut input } => {
                verify_node_repo(tx, node_id, self.repo_name).await?;
                if input.note.is_none() {
                    input.note = self.patch_reason.clone();
                }
                nodes::move_node_in_tx(tx, node_id, input, self.actor).await?;
                self.record_touched(node_id);
            }
            PatchOperation::AddDependency {
                node_id,
                depends_on_id,
            } => {
                verify_node_repo(tx, node_id, self.repo_name).await?;
                dependencies::add_dependency_in_tx(tx, node_id, depends_on_id, self.actor).await?;
                self.record_touched(node_id);
            }
            PatchOperation::RemoveDependency {
                node_id,
                depends_on_id,
            } => {
                verify_node_repo(tx, node_id, self.repo_name).await?;
                dependencies::remove_dependency_in_tx(tx, node_id, depends_on_id, self.actor)
                    .await?;
                self.record_touched(node_id);
            }
            PatchOperation::AddEntry { node_id, input } => {
                verify_node_repo(tx, node_id, self.repo_name).await?;
                entries::add_entry_in_tx(tx, node_id, input, self.actor).await?;
                self.record_touched(node_id);
            }
            PatchOperation::EditEntry { entry_id, input } => {
                let updated = entries::edit_entry_in_tx(tx, entry_id, input, self.actor).await?;
                verify_node_repo(tx, updated.node_id, self.repo_name).await?;
                self.record_touched(updated.node_id);
            }
            PatchOperation::RetireEntry {
                entry_id,
                superseded_by,
            } => {
                let retired =
                    entries::retire_entry_in_tx(tx, entry_id, superseded_by, self.actor).await?;
                verify_node_repo(tx, retired.node_id, self.repo_name).await?;
                self.record_touched(retired.node_id);
            }
            PatchOperation::SetBasis { node_id, entry_ids } => {
                verify_node_repo(tx, node_id, self.repo_name).await?;
                entries::set_basis_in_tx(tx, node_id, &entry_ids, self.actor).await?;
                self.record_touched(node_id);
            }
            PatchOperation::RecordEvidence { node_id, input } => {
                verify_node_repo(tx, node_id, self.repo_name).await?;
                evidence::record_evidence_in_tx(tx, node_id, input, self.actor).await?;
                self.record_touched(node_id);
            }
        }
        Ok(())
    }

    async fn apply_create_node(
        &mut self,
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        op: PatchOperation,
    ) -> anyhow::Result<()> {
        let PatchOperation::CreateNode {
            temp_id,
            parent_id,
            parent_ref,
            kind,
            title,
            body,
            acceptance,
            size,
            state,
            assigned_role,
            note,
        } = op
        else {
            unreachable!();
        };
        anyhow::ensure!(
            !(parent_id.is_some() && parent_ref.is_some()),
            "CreateNode cannot specify both parent_id and parent_ref"
        );
        let resolved_parent = match parent_ref {
            Some(ref key) => Some(
                *self
                    .created_node_ids
                    .get(key)
                    .ok_or_else(|| anyhow::anyhow!("unknown parent_ref '{key}' in patch"))?,
            ),
            None => parent_id,
        };
        let new_id = nodes::create_node_in_tx(
            tx,
            CreateNodeInput {
                repo_name: self.repo_name.to_string(),
                parent_id: resolved_parent,
                kind,
                title,
                body,
                acceptance,
                size,
                state,
                assigned_role,
                attach_current_pty: false,
                note: note.or_else(|| self.patch_reason.clone()),
            },
            self.actor,
        )
        .await?;
        if let Some(key) = temp_id {
            anyhow::ensure!(
                !self.created_node_ids.contains_key(&key),
                "duplicate temp_id '{key}' in patch"
            );
            self.created_node_ids.insert(key, new_id);
        }
        self.record_touched(new_id);
        if let Some(pid) = resolved_parent {
            self.record_touched(pid);
        }
        Ok(())
    }
}

async fn verify_node_repo(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    node_id: Uuid,
    repo_name: &str,
) -> anyhow::Result<()> {
    let actual: Option<String> =
        sqlx::query_scalar("SELECT repo_name FROM visible_plan_nodes($2) WHERE id = $1")
            .bind(node_id)
            .bind(crate::tenant::current())
            .fetch_optional(&mut **tx)
            .await?;
    let actual = actual.ok_or_else(|| anyhow::anyhow!("plan node not found: {node_id}"))?;
    anyhow::ensure!(
        actual == repo_name,
        "plan node {node_id} belongs to repo '{actual}' instead of '{repo_name}'"
    );
    Ok(())
}
