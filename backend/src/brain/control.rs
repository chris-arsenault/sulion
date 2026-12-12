use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::db::Pool;

use super::activity::{self, ActivitySearchQuery, LeadsQuery, MarkReviewedInput, OpenTurnQuery};
use super::episodes::{self, CreateEpisodeInput, ListEpisodesQuery, UpdateEpisodeInput};
use super::inquiries::{self, ListInquiriesQuery, OpenInquiryInput, UpdateInquiryInput};
use super::reflection::{Reflection, ReflectionOptions};
use super::{
    effective_knowledge_with_options, get, history, link, related, save, search, EffectiveQuery,
    RecallContext, Relation, RevisionInput, SearchQuery,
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
    let actor = match session_uuid {
        Some(session) => format!("pty:{pty_id}:session:{session}"),
        None => format!("pty:{pty_id}"),
    };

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
                save(pool, id, None, input, &actor).await?,
            )?)
        }
        BrainControlRequest::Revise {
            id,
            expected_revision,
            input,
        } => Ok(serde_json::to_value(
            save(pool, id, Some(expected_revision), input, &actor).await?,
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
                None,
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
            episodes::create(pool, input, &actor, None).await?,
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
            inquiries::open(pool, input, &actor, None).await?,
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
        BrainControlRequest::MarkReviewed { input } => Ok(serde_json::to_value(
            activity::mark_reviewed(pool, input, None).await?,
        )?),
        BrainControlRequest::Reflect { options } => {
            let runner = Reflection::from_env()?;
            let started = runner.trigger_background(pool.clone(), options).await?;
            Ok(serde_json::to_value(started)?)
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
