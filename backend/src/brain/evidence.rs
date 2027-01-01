use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use super::{Error, Tx};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, sqlx::Type, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub enum EvidenceRole {
    Support,
    Contradiction,
    Correction,
    Verification,
    Motivation,
    Derivation,
    Demonstration,
    Invalidation,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
pub struct EvidenceInput {
    pub role: EvidenceRole,
    pub source: EvidenceSource,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EvidenceSource {
    Turn {
        session_uuid: Uuid,
        turn_id: i64,
    },
    Block {
        session_uuid: Uuid,
        byte_offset: i64,
        block_ordinal: i32,
    },
    PlanEvent {
        #[serde(alias = "plan_id")]
        node_id: Uuid,
        event_id: i64,
    },
    Episode {
        episode_id: Uuid,
    },
    Deployment {
        deployment_id: Uuid,
    },
    Memory {
        memory_id: Uuid,
        revision: i64,
    },
    RepositoryObservation {
        observation_id: Uuid,
    },
    ExecutionObservation {
        observation_id: Uuid,
    },
    Unavailable {
        reason: String,
    },
}

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct Evidence {
    pub role: EvidenceRole,
    pub source_kind: String,
    pub source_id: Option<Uuid>,
    pub source_position: Option<i64>,
    pub block_ordinal: Option<i32>,
    pub agent: Option<String>,
    pub availability: String,
    pub unavailable_reason: Option<String>,
    pub content: Option<Value>,
}

pub(super) struct LocatorColumns {
    pub kind: &'static str,
    pub source_id: Option<Uuid>,
    pub position: Option<i64>,
    pub block_ordinal: Option<i32>,
    pub reason: Option<String>,
}

impl EvidenceSource {
    pub(super) fn columns(&self) -> LocatorColumns {
        match self {
            Self::Turn {
                session_uuid,
                turn_id,
            } => LocatorColumns {
                kind: "turn",
                source_id: Some(*session_uuid),
                position: Some(*turn_id),
                block_ordinal: None,
                reason: None,
            },
            Self::Block {
                session_uuid,
                byte_offset,
                block_ordinal,
            } => LocatorColumns {
                kind: "block",
                source_id: Some(*session_uuid),
                position: Some(*byte_offset),
                block_ordinal: Some(*block_ordinal),
                reason: None,
            },
            Self::PlanEvent { node_id, event_id } => LocatorColumns {
                kind: "plan_event",
                source_id: Some(*node_id),
                position: Some(*event_id),
                block_ordinal: None,
                reason: None,
            },
            Self::Episode { episode_id } => LocatorColumns {
                kind: "episode",
                source_id: Some(*episode_id),
                position: None,
                block_ordinal: None,
                reason: None,
            },
            Self::Deployment { deployment_id } => LocatorColumns {
                kind: "deployment",
                source_id: Some(*deployment_id),
                position: None,
                block_ordinal: None,
                reason: None,
            },
            Self::Memory {
                memory_id,
                revision,
            } => LocatorColumns {
                kind: "memory",
                source_id: Some(*memory_id),
                position: Some(*revision),
                block_ordinal: None,
                reason: None,
            },
            Self::RepositoryObservation { observation_id } => LocatorColumns {
                kind: "repository_observation",
                source_id: Some(*observation_id),
                position: None,
                block_ordinal: None,
                reason: None,
            },
            Self::ExecutionObservation { observation_id } => LocatorColumns {
                kind: "execution_observation",
                source_id: Some(*observation_id),
                position: None,
                block_ordinal: None,
                reason: None,
            },
            Self::Unavailable { reason } => LocatorColumns {
                kind: "unavailable",
                source_id: None,
                position: None,
                block_ordinal: None,
                reason: Some(reason.clone()),
            },
        }
    }
}

/// Validate that a source exists in Postgres and return its block fingerprint
/// when `source_kind = 'block'`.
pub(super) async fn validate_source(
    tx: &mut Tx<'_>,
    cols: &LocatorColumns,
) -> Result<Option<Vec<u8>>, Error> {
    match cols.kind {
        "block" => {
            let fingerprint: Option<Vec<u8>> = sqlx::query_scalar(
                "SELECT fingerprint FROM brain_canonical_blocks JOIN visible_sessions($4) USING(session_uuid)
                 WHERE (session_uuid, byte_offset, ord) = ($1, $2, $3)",
            )
            .bind(cols.source_id)
            .bind(cols.position)
            .bind(cols.block_ordinal)
            .bind(crate::tenant::current()).fetch_optional(&mut **tx)
            .await?;
            let Some(fp) = fingerprint else {
                return Err(Error::Invalid(
                    "evidence source is missing or has no explanation",
                ));
            };
            Ok(Some(fp))
        }
        "turn" => {
            let exists: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM timeline_turns JOIN visible_sessions($3) USING(session_uuid) WHERE (session_uuid, turn_id) = ($1, $2))",
            )
            .bind(cols.source_id)
            .bind(cols.position)
            .bind(crate::tenant::current()).fetch_one(&mut **tx)
            .await?;
            if !exists {
                return Err(Error::Invalid(
                    "evidence source is missing or has no explanation",
                ));
            }
            Ok(None)
        }
        "plan_event" => {
            let exists: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM plan_events WHERE node_id IN (SELECT id FROM visible_plan_nodes($3)) AND (node_id, id) = ($1, $2))",
            )
            .bind(cols.source_id)
            .bind(cols.position)
            .bind(crate::tenant::current()).fetch_one(&mut **tx)
            .await?;
            if !exists {
                return Err(Error::Invalid(
                    "evidence source is missing or has no explanation",
                ));
            }
            Ok(None)
        }
        "episode" => {
            let exists: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM visible_episodes($2) WHERE id = $1)",
            )
            .bind(cols.source_id)
            .bind(crate::tenant::current())
            .fetch_one(&mut **tx)
            .await?;
            if !exists {
                return Err(Error::Invalid(
                    "evidence source is missing or has no explanation",
                ));
            }
            Ok(None)
        }
        "deployment" => {
            let exists: bool =
                sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM dora_deployments WHERE id = $1)")
                    .bind(cols.source_id)
                    .fetch_one(&mut **tx)
                    .await?;
            if !exists {
                return Err(Error::Invalid(
                    "evidence source is missing or has no explanation",
                ));
            }
            Ok(None)
        }
        "memory" => {
            let exists: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM brain_revisions WHERE memory_id IN (SELECT id FROM visible_memories($3)) AND (memory_id, revision) = ($1, $2))",
            )
            .bind(cols.source_id)
            .bind(cols.position)
            .bind(crate::tenant::current()).fetch_one(&mut **tx)
            .await?;
            if !exists {
                return Err(Error::Invalid(
                    "evidence source is missing or has no explanation",
                ));
            }
            Ok(None)
        }
        "repository_observation" | "execution_observation" => {
            let exists: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM brain_observations WHERE id = $1 AND kind = $2 AND owner_visible(owner_id,$3))",
            )
            .bind(cols.source_id)
            .bind(cols.kind)
            .bind(crate::tenant::current())
            .fetch_one(&mut **tx)
            .await?;
            if !exists {
                return Err(Error::Invalid(
                    "evidence source is missing or has no explanation",
                ));
            }
            Ok(None)
        }
        "unavailable" => {
            if cols
                .reason
                .as_deref()
                .is_none_or(|value| value.trim().is_empty())
            {
                return Err(Error::Invalid(
                    "evidence source is missing or has no explanation",
                ));
            }
            Ok(None)
        }
        _ => Err(Error::Invalid(
            "evidence source is missing or has no explanation",
        )),
    }
}

pub(super) async fn write(
    tx: &mut Tx<'_>,
    id: Uuid,
    revision: i64,
    evidence: Option<Vec<EvidenceInput>>,
) -> Result<(), Error> {
    let Some(evidence) = evidence else {
        sqlx::query(
            "INSERT INTO brain_evidence
             SELECT memory_id, $2, ordinal, role, source_kind, source_id, source_position,
                    block_ordinal, source_fingerprint, unavailable_reason
             FROM brain_evidence WHERE memory_id = $1 AND revision = $2 - 1",
        )
        .bind(id)
        .bind(revision)
        .execute(&mut **tx)
        .await?;
        return Ok(());
    };

    for (ordinal, input) in evidence.into_iter().enumerate() {
        let cols = input.source.columns();
        let previous: Option<Option<Vec<u8>>> = sqlx::query_scalar(
            "SELECT source_fingerprint FROM brain_evidence
             WHERE memory_id = $1 AND revision = $2 - 1 AND source_kind = $3
               AND source_id IS NOT DISTINCT FROM $4
               AND source_position IS NOT DISTINCT FROM $5
               AND block_ordinal IS NOT DISTINCT FROM $6
             LIMIT 1",
        )
        .bind(id)
        .bind(revision)
        .bind(cols.kind)
        .bind(cols.source_id)
        .bind(cols.position)
        .bind(cols.block_ordinal)
        .fetch_optional(&mut **tx)
        .await?;

        let fingerprint = match previous {
            Some(prev_fp) => prev_fp,
            None => validate_source(tx, &cols).await?,
        };

        sqlx::query(
            "INSERT INTO brain_evidence (memory_id, revision, ordinal, role, source_kind,
                source_id, source_position, block_ordinal, source_fingerprint, unavailable_reason)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
        )
        .bind(id)
        .bind(revision)
        .bind(i32::try_from(ordinal).map_err(|_| Error::Invalid("too many sources"))?)
        .bind(input.role)
        .bind(cols.kind)
        .bind(cols.source_id)
        .bind(cols.position)
        .bind(cols.block_ordinal)
        .bind(fingerprint)
        .bind(cols.reason)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

/// Shared SQL fragment resolving an evidence table aliased as `x`.
pub(super) const RESOLVE_EVIDENCE_COLUMNS: &str = "
    x.role, x.source_kind, x.source_id, x.source_position, x.block_ordinal,
    s.agent, x.unavailable_reason,
    CASE
      WHEN t.turn_id IS NOT NULL OR p.id IS NOT NULL OR ep.id IS NOT NULL
           OR dep.id IS NOT NULL OR mem.memory_id IS NOT NULL OR obs.id IS NOT NULL THEN 'available'
      WHEN b.fingerprint = x.source_fingerprint THEN 'available'
      WHEN b.fingerprint IS NOT NULL THEN 'changed'
      WHEN x.source_kind = 'unavailable' THEN 'unavailable'
      WHEN s.purged_at IS NOT NULL AND s.archive_key IS NOT NULL THEN 'archived'
      ELSE 'missing'
    END AS availability,
    CASE
      WHEN x.source_kind = 'turn' AND t.turn_id IS NOT NULL
        THEN jsonb_build_object('preview', t.preview, 'start_timestamp', t.start_timestamp)
      WHEN x.source_kind = 'plan_event' AND p.id IS NOT NULL THEN to_jsonb(p)
      WHEN x.source_kind = 'episode' AND ep.id IS NOT NULL
        THEN jsonb_build_object('id', ep.id, 'title', ep.title, 'summary', ep.summary, 'state', ep.state)
      WHEN x.source_kind = 'deployment' AND dep.id IS NOT NULL
        THEN jsonb_build_object('id', dep.id, 'repo_name', dep.repo_name, 'revision', dep.revision,
                                'outcome', dep.outcome, 'rework', dep.rework, 'deployed_at', dep.deployed_at,
                                'failed_at', dep.failed_at, 'recovered_at', dep.recovered_at, 'source_url', dep.source_url)
      WHEN x.source_kind = 'memory' AND mem.memory_id IS NOT NULL
        THEN jsonb_build_object('memory_id', mem.memory_id, 'revision', mem.revision, 'kind', mem.kind,
                                'title', mem.title, 'authority', mem.authority, 'state', mem.state)
      WHEN x.source_kind IN ('repository_observation', 'execution_observation') AND obs.id IS NOT NULL
        THEN jsonb_build_object('id', obs.id, 'kind', obs.kind, 'repository', obs.repository,
                                'commit_sha', obs.commit_sha, 'dirty', obs.dirty,
                                'file_path', obs.file_path, 'command', obs.command,
                                'exit_code', obs.exit_code, 'summary', obs.summary,
                                'output_excerpt', obs.output_excerpt, 'created_at', obs.created_at)
      WHEN b.fingerprint = x.source_fingerprint THEN b.content
    END AS content";

pub(super) const RESOLVE_EVIDENCE_JOINS: &str = "
    LEFT JOIN visible_sessions((SELECT scope FROM evidence_scope)) s ON x.source_kind IN ('turn', 'block') AND s.session_uuid = x.source_id
    LEFT JOIN timeline_turns t ON s.session_uuid IS NOT NULL AND x.source_kind = 'turn'
      AND (t.session_uuid, t.turn_id) = (x.source_id, x.source_position)
    LEFT JOIN brain_canonical_blocks b ON s.session_uuid IS NOT NULL AND x.source_kind = 'block'
      AND (b.session_uuid, b.byte_offset, b.ord) = (x.source_id, x.source_position, x.block_ordinal)
    LEFT JOIN plan_events p ON x.source_kind = 'plan_event'
      AND p.node_id IN (SELECT id FROM visible_plan_nodes((SELECT scope FROM evidence_scope)))
      AND (p.node_id, p.id) = (x.source_id, x.source_position)
    LEFT JOIN visible_episodes((SELECT scope FROM evidence_scope)) ep ON x.source_kind = 'episode' AND ep.id = x.source_id
    LEFT JOIN dora_deployments dep ON x.source_kind = 'deployment' AND dep.id = x.source_id
    LEFT JOIN brain_revisions mem ON x.source_kind = 'memory'
      AND mem.memory_id IN (SELECT id FROM visible_memories((SELECT scope FROM evidence_scope)))
      AND (mem.memory_id, mem.revision) = (x.source_id, x.source_position)
    LEFT JOIN brain_observations obs ON x.source_kind IN ('repository_observation', 'execution_observation')
      AND obs.id = x.source_id AND owner_visible(obs.owner_id,(SELECT scope FROM evidence_scope))";

pub(super) async fn load(
    tx: &mut Tx<'_>,
    id: Uuid,
    revision: i64,
) -> Result<Vec<Evidence>, sqlx::Error> {
    let sql = format!(
        "WITH evidence_scope(scope) AS (VALUES ($3::text))
         SELECT {RESOLVE_EVIDENCE_COLUMNS}
         FROM brain_evidence x
         {RESOLVE_EVIDENCE_JOINS}
         WHERE (x.memory_id, x.revision) = ($1, $2) ORDER BY x.ordinal"
    );
    sqlx::query_as::<_, Evidence>(&sql)
        .bind(id)
        .bind(revision)
        .bind(crate::tenant::current())
        .fetch_all(&mut **tx)
        .await
}
