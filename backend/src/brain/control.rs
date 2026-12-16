use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::db::Pool;

use super::activity::{self, ActivitySearchQuery, LeadsQuery, MarkReviewedInput, OpenTurnQuery};
use super::episodes::{self, CreateEpisodeInput, ListEpisodesQuery, UpdateEpisodeInput};
use super::inquiries::{self, ListInquiriesQuery, OpenInquiryInput, UpdateInquiryInput};
use super::reflection::ReflectionOptions;
use super::{
    effective_knowledge_with_options, get, history, link, related, save_with_job, search,
    EffectiveQuery, RecallContext, Relation, RevisionInput, SearchQuery,
};

#[derive(Debug, PartialEq, Deserialize, Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum BrainControlRequest {
    Recall {
        query: EffectiveQuery,
        #[serde(default)]
        use_pty_repo_default: bool,
    },
    Search {
        query: SearchQuery,
    },
    Get {
        id: Uuid,
        revision: Option<i64>,
    },
    History {
        id: Uuid,
        before: Option<i64>,
        limit: Option<i64>,
    },
    Related {
        id: Uuid,
        revision: Option<i64>,
    },
    Create {
        id: Option<Uuid>,
        input: RevisionInput,
    },
    Revise {
        id: Uuid,
        expected_revision: i64,
        input: RevisionInput,
    },
    Link {
        id: Uuid,
        expected_revision: i64,
        relation: Relation,
        change_reason: Option<String>,
    },
    EpisodeList {
        query: ListEpisodesQuery,
    },
    EpisodeGet {
        id: Uuid,
    },
    EpisodeCreate {
        input: CreateEpisodeInput,
    },
    EpisodeUpdate {
        id: Uuid,
        input: UpdateEpisodeInput,
    },
    InquiryList {
        query: ListInquiriesQuery,
    },
    InquiryGet {
        id: Uuid,
    },
    InquiryOpen {
        input: OpenInquiryInput,
    },
    InquiryUpdate {
        id: Uuid,
        input: UpdateInquiryInput,
    },
    Leads {
        query: LeadsQuery,
    },
    ActivitySearch {
        query: ActivitySearchQuery,
    },
    OpenTurn {
        query: OpenTurnQuery,
    },
    MarkReviewed {
        input: MarkReviewedInput,
    },
    Cognition {
        action: String,
        input: Value,
    },
    Reflect {
        options: ReflectionOptions,
    },
    Candidates {
        query: super::reconcile::CandidateQuery,
    },
    Feedback {
        input: super::effectiveness::RecordFeedbackInput,
    },
    Effectiveness,
}

pub async fn dispatch(
    pool: &Pool,
    pty_id: Uuid,
    repo_name: &str,
    request: BrainControlRequest,
) -> anyhow::Result<Value> {
    let session_uuid: Option<Uuid> =
        sqlx::query_scalar("SELECT current_session_uuid FROM pty_sessions WHERE id = $1")
            .bind(pty_id)
            .fetch_optional(pool)
            .await?
            .flatten();
    let (actor, job) = authorize(pool, pty_id, session_uuid, &request).await?;
    let job_id = job.as_ref().map(|v| v.1);
    match request {
        BrainControlRequest::Recall {
            mut query,
            use_pty_repo_default,
        } => {
            if use_pty_repo_default
                && query.repository.is_none()
                && query.collection_id.is_none()
                && !repo_name.is_empty()
            {
                query.repository = Some(repo_name.to_owned());
            }
            let ctx = RecallContext {
                pty_session_id: Some(pty_id),
                agent_session_uuid: session_uuid,
            };
            Ok(serde_json::to_value(
                effective_knowledge_with_options(pool, query, None, Some(ctx)).await?,
            )?)
        }
        BrainControlRequest::Search { query } => {
            Ok(serde_json::to_value(search(pool, query, None).await?)?)
        }
        BrainControlRequest::Get { id, revision } => {
            Ok(serde_json::to_value(get(pool, id, revision).await?)?)
        }
        BrainControlRequest::History { id, before, limit } => Ok(serde_json::to_value(
            history(pool, id, before, limit.unwrap_or(25)).await?,
        )?),
        BrainControlRequest::Related { id, revision } => {
            Ok(serde_json::to_value(related(pool, id, revision).await?)?)
        }
        BrainControlRequest::Create { id, input } => {
            let id = id.unwrap_or_else(Uuid::new_v4);
            Ok(serde_json::to_value(
                save_with_job(pool, id, None, input, &actor, job_id).await?,
            )?)
        }
        BrainControlRequest::Revise {
            id,
            expected_revision,
            input,
        } => Ok(serde_json::to_value(
            save_with_job(pool, id, Some(expected_revision), input, &actor, job_id).await?,
        )?),
        BrainControlRequest::Link {
            id,
            expected_revision,
            relation,
            change_reason,
        } => Ok(serde_json::to_value(
            link(
                pool,
                id,
                expected_revision,
                relation,
                change_reason,
                &actor,
                job_id,
            )
            .await?,
        )?),
        BrainControlRequest::EpisodeList { query } => {
            Ok(serde_json::to_value(episodes::list(pool, query).await?)?)
        }
        BrainControlRequest::EpisodeGet { id } => {
            Ok(serde_json::to_value(episodes::get(pool, id).await?)?)
        }
        BrainControlRequest::EpisodeCreate { input } => Ok(serde_json::to_value(
            episodes::create(pool, input, &actor, job_id).await?,
        )?),
        BrainControlRequest::EpisodeUpdate { id, input } => Ok(serde_json::to_value(
            episodes::update(pool, id, input).await?,
        )?),
        BrainControlRequest::InquiryList { query } => {
            Ok(serde_json::to_value(inquiries::list(pool, query).await?)?)
        }
        BrainControlRequest::InquiryGet { id } => {
            Ok(serde_json::to_value(inquiries::get(pool, id).await?)?)
        }
        BrainControlRequest::InquiryOpen { input } => Ok(serde_json::to_value(
            inquiries::open(pool, input, &actor, job_id).await?,
        )?),
        BrainControlRequest::InquiryUpdate { id, input } => Ok(serde_json::to_value(
            inquiries::update(pool, id, input).await?,
        )?),
        BrainControlRequest::Leads { query } => Ok(serde_json::to_value(
            activity::list_leads(pool, query).await?,
        )?),
        BrainControlRequest::ActivitySearch { query } => Ok(serde_json::to_value(
            activity::search_activity(pool, query).await?,
        )?),
        BrainControlRequest::OpenTurn { query } => Ok(serde_json::to_value(
            activity::open_turn(pool, query).await?,
        )?),
        BrainControlRequest::MarkReviewed { input } => mark_reviewed(pool, input, job_id).await,
        BrainControlRequest::Reflect { options } => {
            anyhow::ensure!(
                job_id.is_none(),
                "a background job cannot schedule reflection"
            );
            super::reflection::schedule(pool, options).await
        }
        BrainControlRequest::Cognition { action, input } => {
            cognition(
                pool,
                &action,
                input,
                &actor,
                job.as_ref().map(|j| j.0.as_str()),
                job_id.map(|_| pty_id).or(session_uuid),
            )
            .await
        }
        BrainControlRequest::Candidates { query } => Ok(serde_json::to_value(
            super::reconcile::list_candidates(pool, &query).await?,
        )?),
        BrainControlRequest::Feedback { input } => Ok(serde_json::to_value(
            super::effectiveness::record_feedback(pool, input, &actor).await?,
        )?),
        BrainControlRequest::Effectiveness => Ok(serde_json::to_value(
            super::effectiveness::summarize(pool).await?,
        )?),
    }
}

async fn authorize(
    pool: &Pool,
    pty_id: Uuid,
    session_uuid: Option<Uuid>,
    request: &BrainControlRequest,
) -> anyhow::Result<(String, Option<(String, i64)>)> {
    let actor = match session_uuid {
        Some(session) => format!("pty:{pty_id}:session:{session}"),
        None => format!("pty:{pty_id}"),
    };

    let job: Option<(String, i64)> = sqlx::query_as(
        "SELECT b.kind,b.job_id FROM brain_cognition_sessions b
          JOIN pty_sessions p ON p.id=b.session_uuid
         WHERE p.id=$1 AND p.state='live' AND b.job_id IS NOT NULL",
    )
    .bind(pty_id)
    .fetch_optional(pool)
    .await?;
    let target = crate::tenant::current();
    if request.is_write() {
        let own = crate::tenant::resolve(pool, Some(pty_id), None, None).await?;
        // Only a registered cognition job can author knowledge for the
        // personal history it was explicitly asked to review.
        anyhow::ensure!(
            target == own || (own == "sulion" && target == "personal" && job.is_some()),
            "tenant overrides are for reads only"
        );
    }
    let actor = if let Some((kind, _)) = &job {
        if kind == "maintenance"
            && !matches!(
                request,
                BrainControlRequest::Recall { .. }
                    | BrainControlRequest::Search { .. }
                    | BrainControlRequest::Get { .. }
            )
        {
            anyhow::bail!("maintenance knowledge access is read only")
        }
        if let BrainControlRequest::Create { input, .. }
        | BrainControlRequest::Revise { input, .. } = request
        {
            enforce_authority_bounds(kind, input)?;
        }
        format!("brain:{kind}")
    } else {
        actor
    };
    Ok((actor, job))
}
async fn cognition(
    pool: &Pool,
    action: &str,
    input: Value,
    actor: &str,
    kind: Option<&str>,
    session: Option<Uuid>,
) -> anyhow::Result<Value> {
    match action {
        "backfill-status" => Ok(serde_json::to_value(
            activity::backfill_status(pool).await?,
        )?),
        "advance-backfill" if kind == Some("reflection") => Ok(serde_json::to_value(
            activity::advance_backfill_cursor(pool, serde_json::from_value(input)?).await?,
        )?),
        "review-pair" => {
            super::reconcile::mark_reviewed(pool, serde_json::from_value(input)?, actor).await?;
            Ok(serde_json::json!({"reviewed":true}))
        }
        "observe" => Ok(serde_json::to_value(
            super::observations::record(pool, serde_json::from_value(input)?, session).await?,
        )?),
        "ci-status" => Ok(serde_json::to_value(
            super::observations::query_repo_ci_status(pool, &serde_json::from_value(input)?)
                .await?,
        )?),
        "propose-rollout" if matches!(kind, Some("reflection" | "synthesis")) => {
            let input: crate::maintenance::ecosystem::ProposeRolloutInput =
                serde_json::from_value(input)?;
            super::get(pool, input.brain_memory_id, None).await?;
            let id = crate::maintenance::ecosystem::propose_rollout(pool, input).await?;
            Ok(serde_json::json!({"rollout_id":id}))
        }
        _ => anyhow::bail!("operation unavailable to this session"),
    }
}

fn enforce_authority_bounds(kind: &str, input: &RevisionInput) -> Result<(), super::Error> {
    use super::Error;
    if input.mandatory {
        return Err(Error::Invalid(
                "background cognition cannot mint mandatory guidance; promote mandatory policies explicitly via CLI or UI",
            ));
    }
    match input.authority {
            super::Authority::Observation | super::Authority::Inference => Ok(()),
            super::Authority::User if kind=="reflection" => {
                let has_primary_source = input.evidence.as_deref().is_some_and(|evs| {
                    evs.iter().any(|ev| {
                        matches!(
                            ev.source,
                            super::EvidenceSource::Block { .. }
                                | super::EvidenceSource::Turn { .. }
                                | super::EvidenceSource::PlanEvent { .. }
                        )
                    })
                });
                if !has_primary_source {
                    return Err(Error::Invalid(
                        "reflection requires direct block, turn, or plan_event evidence to record authority='user'",
                    ));
                }
                Ok(())
            }
            super::Authority::User | super::Authority::Project => Err(Error::Invalid(
                "background cognition cannot mint project authority or ungrounded user authority; use observation or inference",
            )),
        }
}

impl BrainControlRequest {
    fn is_write(&self) -> bool {
        use BrainControlRequest::*;
        match self {
            Recall { .. }
            | Search { .. }
            | Get { .. }
            | History { .. }
            | Related { .. }
            | EpisodeList { .. }
            | EpisodeGet { .. }
            | InquiryList { .. }
            | InquiryGet { .. }
            | Leads { .. }
            | ActivitySearch { .. }
            | OpenTurn { .. }
            | Candidates { .. }
            | Effectiveness => false,
            Cognition { action, .. } => !matches!(action.as_str(), "ci-status" | "backfill-status"),
            _ => true,
        }
    }
}

async fn mark_reviewed(
    pool: &Pool,
    input: MarkReviewedInput,
    job_id: Option<i64>,
) -> anyhow::Result<Value> {
    let receipt = activity::mark_reviewed(pool, input, job_id).await?;
    if let Some(id) = job_id {
        sqlx::query("UPDATE ingest_jobs SET progress_current=progress_current+$1, updated_at=now() WHERE id=$2")
            .bind(receipt.total() as i64)
            .bind(id)
            .execute(pool)
            .await?;
    }
    Ok(serde_json::to_value(receipt)?)
}
