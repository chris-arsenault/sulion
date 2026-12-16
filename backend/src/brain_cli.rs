//! Terminal CLI (`sulion brain ...`) sharing the Brain service over the
//! PTY correlate socket, with hybrid semantic recall via Retrieval when available.

use std::ffi::OsString;

use anyhow::{anyhow, bail};
use chrono::{DateTime, Duration, Utc};
use serde_json::Value;
use uuid::Uuid;

use crate::brain::activity::{ActivitySearchQuery, LeadsQuery, OpenTurnQuery};
use crate::brain::control::BrainControlRequest;
use crate::brain::episodes::{
    CreateEpisodeInput, EpisodeEvidenceInput, EpisodeState, ListEpisodesQuery, UpdateEpisodeInput,
};
use crate::brain::inquiries::{
    InquiryPriority, InquiryStatus, ListInquiriesQuery, OpenInquiryInput, UpdateInquiryInput,
};
use crate::brain::reflection::ReflectionOptions;
use crate::brain::{
    Authority, EffectiveQuery, EvidenceInput, KnowledgeKind, KnowledgeState, Relation,
    RelationKind, RevisionInput, SearchQuery,
};
use crate::cli_http::{agent_session_id, bearer_headers, build_url, env_optional, insert_header};
use crate::correlate::{call, ControlRequest};

mod display;

pub async fn run(args: &[OsString]) -> anyhow::Result<i32> {
    let mut args = args
        .iter()
        .map(|arg| {
            arg.to_str()
                .map(str::to_string)
                .ok_or_else(|| anyhow!("brain arguments must be valid UTF-8"))
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    match crate::tenant::take_scope(&mut args)? {
        Some(scope) => crate::tenant::SCOPE.scope(scope, run_scoped(args)).await,
        None => run_scoped(args).await,
    }
}
async fn run_scoped(mut args: Vec<String>) -> anyhow::Result<i32> {
    let json = take_flag(&mut args, "--json");
    let Some(command) = args.first().cloned() else {
        print_help();
        return Ok(64);
    };
    if matches!(command.as_str(), "help" | "-h" | "--help") {
        print_help();
        return Ok(0);
    }
    args.remove(0);

    if command == "recall" {
        return run_recall(args, json).await;
    }
    if command == "context" {
        return run_context(args).await;
    }
    if command == "reflect" {
        return run_reflect(args, json).await;
    }

    let request = match parse_command(&command, args) {
        Ok(req) => req,
        Err(err) => {
            eprintln!("sulion brain: {err}");
            eprintln!("next: sulion brain help");
            return Ok(64);
        }
    };
    run_control(&command, request, json).await
}

fn print_help() {
    println!(
        "\
Sulion Brain — shared engineering knowledge CLI

Usage: sulion brain [--tenant NAME | --all-tenants] [--json] <command> ...

Recall & read:
  recall [query] [--repo <name>|--global] [--collection <uuid>] [--tag <t>...] [--limit <n>] [--no-log]
  context [--repo <name>|--global] [--tag <t>...] [--budget <chars>] [--no-log]
  search [query] [--kind <k>] [--authority <a>] [--repo <name>] [--state <s>] [--valid-at <rfc3339>] [--limit <n>]
  get <memory-uuid> [--revision <n>]
  history <memory-uuid> [--before <n>] [--limit <n>]
  related <memory-uuid> [--revision <n>]
  candidates [--repo <name>] [--min-sim <0..1>] [--limit <n>]
  effectiveness
  feedback <memory-uuid> --verdict helpful|exception|misapplied|ignored|retrieval_miss [--event <uuid>] [--revision <n>] [--note <text>]

Write & link:
  create --kind <k> --title <t> --body <b> [--authority <a>] [--repo <name>|--collection <uuid>] [--tag <t>...] [--mandatory] [--confidence <0..1>] [--evidence-json <json>]
  revise <memory-uuid> --expected <rev> --kind <k> --title <t> --body <b> [--authority <a>] [--state <s>] [--reason <text>] [--evidence-json <json>]
  link <memory-uuid> --expected <rev> --kind <relation> --target <uuid>:<rev> [--reason <text>]

Episodes & inquiries:
  episode list [--repo <name>] [--state open|resolved|archived] [--q <text>]
  episode get <episode-uuid>
  episode create --title <t> --summary <s> [--repo <name>] [--evidence-json <json>]
  episode append <episode-uuid> [--title <t>] [--summary <s>] [--state <st>] [--evidence-json <json>]
  inquiry list [--repo <name>] [--status open|investigating|resolved|dismissed] [--priority low|normal|high] [--q <text>]
  inquiry get <inquiry-uuid>
  inquiry open --question <q> [--context <c>] [--priority low|normal|high] [--repo <name>] [--evidence-json <json>]
  inquiry resolve <inquiry-uuid> [--status resolved|dismissed|investigating] [--resolution <text>] [--memory <uuid>] [--evidence-json <json>]

Activity discovery & reflection:
  leads [--repo <name>] [--hours <n>] [--all] [--limit <n>]
  activity search [query] [--repo <name>] [--session <uuid>] [--agent <name>] [--all] [--limit <n>] [--offset <n>]
  activity open <session-uuid> <turn-id> [--offset <n>]
  reflect [--repo <name>]
  leads [--since RFC3339 --until RFC3339]
  mark-reviewed JSON (turns, plan_events and deployments)
  backfill-status | advance-backfill RFC3339
  review-pair JSON (left_memory_id, left_revision, right_memory_id, right_revision, outcome)
  observe JSON (kind, repository?, commit_sha?, dirty, file_path?, command?, exit_code?, summary, output_excerpt, inquiry_id?)
  ci-status JSON (repository?, limit?)
  propose-rollout JSON (brain_memory_id, source_repo, source_commit?, title, summary, instructions, applicability_tags)"
    );
}

async fn run_recall(mut args: Vec<String>, json: bool) -> anyhow::Result<i32> {
    let global = take_flag(&mut args, "--global");
    let no_log = take_flag(&mut args, "--no-log");
    let repository = take_option(&mut args, "--repo")?;
    let collection_id = take_uuid_option(&mut args, "--collection")?;
    let applicability = take_repeated(&mut args, "--tag")?;
    let limit = take_i64_option(&mut args, "--limit")?;
    let q = positional_joined(&args);

    let query = EffectiveQuery {
        repository,
        collection_id,
        applicability,
        q,
        limit,
        log_recall: if no_log { Some(false) } else { Some(true) },
    };

    // Prefer hybrid semantic + lexical recall through Retrieval when configured.
    if let (Some(base_url), Some(token)) = (
        env_optional("SULION_RETRIEVAL_URL"),
        env_optional("SULION_RETRIEVAL_TOKEN"),
    ) {
        if let Ok(value) = call_retrieval_effective(&base_url, &token, &query, !global).await {
            display::print_formatted("recall", &value, json)?;
            return Ok(0);
        }
    }

    run_control(
        "recall",
        BrainControlRequest::Recall {
            query,
            use_pty_repo_default: !global,
        },
        json,
    )
    .await
}

async fn run_context(mut args: Vec<String>) -> anyhow::Result<i32> {
    let global = take_flag(&mut args, "--global");
    let no_log = take_flag(&mut args, "--no-log");
    let repository = take_option(&mut args, "--repo")?;
    let applicability = take_repeated(&mut args, "--tag")?;
    let budget = take_i64_option(&mut args, "--budget")?
        .unwrap_or(4000)
        .clamp(400, 16000) as usize;
    let query = EffectiveQuery {
        repository,
        collection_id: None,
        applicability,
        q: positional_joined(&args),
        limit: Some(12),
        log_recall: if no_log { Some(false) } else { Some(true) },
    };

    let value = fetch_effective_value(&query, !global).await?;
    let rendered = format_startup_context(&value, budget);
    if !rendered.is_empty() {
        print!("{rendered}");
    }
    Ok(0)
}

pub(crate) async fn fetch_effective_value(
    query: &EffectiveQuery,
    use_repo_default: bool,
) -> anyhow::Result<Value> {
    if let (Some(base_url), Some(token)) = (
        env_optional("SULION_RETRIEVAL_URL"),
        env_optional("SULION_RETRIEVAL_TOKEN"),
    ) {
        if let Ok(value) =
            call_retrieval_effective(&base_url, &token, query, use_repo_default).await
        {
            return Ok(value);
        }
    }
    let resp = call(ControlRequest::Brain(Box::new(
        BrainControlRequest::Recall {
            query: query.clone(),
            use_pty_repo_default: use_repo_default,
        },
    )))
    .await?;
    if !resp.ok {
        bail!(
            "{}",
            resp.error.as_deref().unwrap_or("brain recall refused")
        );
    }
    Ok(resp.data.unwrap_or(Value::Null))
}

/// Formats effective Brain knowledge into a compact, budgeted startup context
/// block carrying memory IDs, revisions, authority, and conflicts for agent
/// harnesses. Returns an empty string when no memories or conflicts apply.
pub(crate) fn format_startup_context(value: &Value, budget_chars: usize) -> String {
    let mandatory = value
        .get("mandatory")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let relevant = value
        .get("relevant")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let conflicts = value
        .get("conflicts")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    if mandatory.is_empty() && relevant.is_empty() && conflicts.is_empty() {
        return String::new();
    }

    let mut out = String::from(
        "# Sulion Brain Context (auto-recalled; inspect details with `sulion brain get <id>`)\n",
    );
    let mut append_section = |heading: &str, items: &[Value]| {
        if items.is_empty() || out.len() >= budget_chars {
            return;
        }
        out.push_str(heading);
        for item in items {
            let id = item
                .get("memory_id")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            let rev = item.get("revision").and_then(Value::as_i64).unwrap_or(1);
            let title = item.get("title").and_then(Value::as_str).unwrap_or("");
            let body = item.get("body").and_then(Value::as_str).unwrap_or("");
            let auth = item.get("authority").and_then(Value::as_str).unwrap_or("");
            let scope = item
                .get("repository")
                .and_then(Value::as_str)
                .unwrap_or("global");
            let compact: String = body.split_whitespace().collect::<Vec<_>>().join(" ");
            let excerpt: String = compact.chars().take(360).collect();
            let suffix = if compact.chars().count() > 360 {
                "…"
            } else {
                ""
            };
            let line =
                format!("- [{id}@{rev} · {auth} · {scope}] **{title}**: {excerpt}{suffix}\n");
            if out.len() + line.len() > budget_chars {
                break;
            }
            out.push_str(&line);
        }
    };

    append_section("\n## Mandatory guidance\n", mandatory);
    append_section("\n## Relevant memories\n", relevant);
    if !conflicts.is_empty() && out.len() + 120 < budget_chars {
        out.push_str(&format!(
            "\n## Unresolved conflicts ({})\nCheck `sulion brain recall` before assuming precedence.\n",
            conflicts.len()
        ));
    }
    out
}

async fn run_reflect(mut args: Vec<String>, json: bool) -> anyhow::Result<i32> {
    let repository = take_option(&mut args, "--repo")?;
    if !args.is_empty() {
        bail!("reflect accepts only --repo");
    }
    let options = ReflectionOptions { repository };
    run_control("reflect", BrainControlRequest::Reflect { options }, json).await
}

async fn call_retrieval_effective(
    base_url: &str,
    token: &str,
    query: &EffectiveQuery,
    use_repo_default: bool,
) -> anyhow::Result<Value> {
    let client = crate::node_protocol::tls::control_http_client();
    let url = build_url(
        base_url,
        "/v1/brain/effective",
        &[],
        "invalid retrieval URL",
    )?;
    let mut headers = bearer_headers(token, "invalid retrieval token header")?;
    if use_repo_default && query.repository.is_none() && query.collection_id.is_none() {
        let repo = env_optional("SULION_REPO_NAME");
        insert_header(&mut headers, "x-sulion-repo", repo.as_deref())?;
    }
    let pty_id = env_optional("SULION_PTY_ID");
    insert_header(
        &mut headers,
        crate::tenant::HEADER,
        crate::tenant::selected().as_deref(),
    )?;
    insert_header(&mut headers, "x-sulion-pty-id", pty_id.as_deref())?;
    let session = agent_session_id();
    insert_header(
        &mut headers,
        "x-sulion-agent-session-id",
        session.as_deref(),
    )?;
    let resp = client
        .post(url)
        .headers(headers)
        .json(query)
        .send()
        .await?
        .error_for_status()?;
    Ok(resp.json::<Value>().await?)
}

fn parse_command(command: &str, args: Vec<String>) -> anyhow::Result<BrainControlRequest> {
    match command {
        "mark-reviewed" => Ok(BrainControlRequest::MarkReviewed {
            input: serde_json::from_str(single(&args)?)?,
        }),
        "advance-backfill" | "backfill-status" | "review-pair" | "observe" | "ci-status"
        | "propose-rollout" => {
            let input = match command {
                "advance-backfill" => Value::String(single(&args)?.into()),
                "backfill-status" => Value::Null,
                _ => serde_json::from_str(single(&args)?)?,
            };
            Ok(BrainControlRequest::Cognition {
                action: command.into(),
                input,
            })
        }
        "search" => parse_search(args),
        "get" => parse_get(args),
        "history" => parse_history(args),
        "related" => parse_related(args),
        "create" => parse_create(args),
        "revise" => parse_revise(args),
        "link" => parse_link(args),
        "episode" => parse_episode(args),
        "inquiry" => parse_inquiry(args),
        "leads" => parse_leads(args),
        "activity" => parse_activity(args),
        "candidates" => parse_candidates(args),
        "feedback" => parse_feedback(args),
        "effectiveness" => Ok(BrainControlRequest::Effectiveness),
        other => bail!("unknown command: {other}"),
    }
}

fn parse_search(mut args: Vec<String>) -> anyhow::Result<BrainControlRequest> {
    let kind = take_enum_option::<KnowledgeKind>(&mut args, "--kind")?;
    let authority = take_enum_option::<Authority>(&mut args, "--authority")?;
    let repository = take_option(&mut args, "--repo")?;
    let collection_id = take_uuid_option(&mut args, "--collection")?;
    let state = take_enum_option::<KnowledgeState>(&mut args, "--state")?;
    let valid_at = take_datetime_option(&mut args, "--valid-at")?;
    let limit = take_i64_option(&mut args, "--limit")?;
    let offset = take_i64_option(&mut args, "--offset")?;
    let q = positional_joined(&args);
    Ok(BrainControlRequest::Search {
        query: SearchQuery {
            q,
            kind,
            authority,
            repository,
            collection_id,
            state,
            valid_at,
            limit,
            offset,
        },
    })
}

fn parse_get(mut args: Vec<String>) -> anyhow::Result<BrainControlRequest> {
    let revision = take_i64_option(&mut args, "--revision")?;
    let id = parse_positional_uuid(&args, 0, "memory UUID")?;
    Ok(BrainControlRequest::Get { id, revision })
}

fn parse_history(mut args: Vec<String>) -> anyhow::Result<BrainControlRequest> {
    let before = take_i64_option(&mut args, "--before")?;
    let limit = take_i64_option(&mut args, "--limit")?;
    let id = parse_positional_uuid(&args, 0, "memory UUID")?;
    Ok(BrainControlRequest::History { id, before, limit })
}

fn parse_related(mut args: Vec<String>) -> anyhow::Result<BrainControlRequest> {
    let revision = take_i64_option(&mut args, "--revision")?;
    let id = parse_positional_uuid(&args, 0, "memory UUID")?;
    Ok(BrainControlRequest::Related { id, revision })
}

fn parse_create(mut args: Vec<String>) -> anyhow::Result<BrainControlRequest> {
    let id = take_uuid_option(&mut args, "--id")?;
    let input = parse_revision_input(&mut args)?;
    Ok(BrainControlRequest::Create { id, input })
}

fn parse_revise(mut args: Vec<String>) -> anyhow::Result<BrainControlRequest> {
    let expected_revision = take_i64_option(&mut args, "--expected")?
        .ok_or_else(|| anyhow!("--expected <revision> is required"))?;
    let input = parse_revision_input(&mut args)?;
    let id = parse_positional_uuid(&args, 0, "memory UUID")?;
    Ok(BrainControlRequest::Revise {
        id,
        expected_revision,
        input,
    })
}

fn parse_revision_input(args: &mut Vec<String>) -> anyhow::Result<RevisionInput> {
    let kind = take_enum_option::<KnowledgeKind>(args, "--kind")?
        .ok_or_else(|| anyhow!("--kind is required"))?;
    let title = take_option(args, "--title")?.ok_or_else(|| anyhow!("--title is required"))?;
    let body = take_option(args, "--body")?.ok_or_else(|| anyhow!("--body is required"))?;
    let authority =
        take_enum_option::<Authority>(args, "--authority")?.unwrap_or(Authority::Observation);
    let mandatory = take_flag(args, "--mandatory");
    let confidence = take_option(args, "--confidence")?
        .map(|s| {
            s.parse::<f32>()
                .map_err(|_| anyhow!("invalid --confidence"))
        })
        .transpose()?;
    let repository = take_option(args, "--repo")?;
    let collection_id = take_uuid_option(args, "--collection")?;
    let applicability = take_repeated(args, "--tag")?;
    let state = take_enum_option::<KnowledgeState>(args, "--state")?.unwrap_or_default();
    let valid_from = take_datetime_option(args, "--valid-from")?;
    let valid_until = take_datetime_option(args, "--valid-until")?;
    let change_reason = take_option(args, "--reason")?;
    let evidence = take_json_option::<Vec<EvidenceInput>>(args, "--evidence-json")?;
    let relations = take_json_option::<Vec<Relation>>(args, "--relations-json")?;
    Ok(RevisionInput {
        kind,
        title,
        body,
        authority,
        mandatory,
        confidence,
        repository,
        collection_id,
        applicability,
        state,
        valid_from,
        valid_until,
        change_reason,
        evidence,
        relations,
    })
}

fn parse_link(mut args: Vec<String>) -> anyhow::Result<BrainControlRequest> {
    let expected_revision = take_i64_option(&mut args, "--expected")?
        .ok_or_else(|| anyhow!("--expected <revision> is required"))?;
    let kind = take_enum_option::<RelationKind>(&mut args, "--kind")?
        .ok_or_else(|| anyhow!("--kind <relation> is required"))?;
    let target = take_option(&mut args, "--target")?
        .ok_or_else(|| anyhow!("--target <memory-uuid>:<revision> is required"))?;
    let (target_id, target_revision) = target
        .split_once(':')
        .ok_or_else(|| anyhow!("--target must be <memory-uuid>:<revision>"))?;
    let target_id = Uuid::parse_str(target_id).map_err(|_| anyhow!("invalid target UUID"))?;
    let target_revision = target_revision
        .parse::<i64>()
        .map_err(|_| anyhow!("invalid target revision"))?;
    let change_reason = take_option(&mut args, "--reason")?;
    let id = parse_positional_uuid(&args, 0, "memory UUID")?;
    Ok(BrainControlRequest::Link {
        id,
        expected_revision,
        relation: Relation {
            kind,
            target_id,
            target_revision,
        },
        change_reason,
    })
}

fn parse_episode(mut args: Vec<String>) -> anyhow::Result<BrainControlRequest> {
    let Some(sub) = args.first().cloned() else {
        bail!("episode requires a subcommand: list, get, create, append");
    };
    args.remove(0);
    match sub.as_str() {
        "list" => Ok(BrainControlRequest::EpisodeList {
            query: ListEpisodesQuery {
                repository: take_option(&mut args, "--repo")?,
                collection_id: take_uuid_option(&mut args, "--collection")?,
                state: take_enum_option::<EpisodeState>(&mut args, "--state")?,
                q: take_option(&mut args, "--q")?.or_else(|| positional_joined(&args)),
                limit: take_i64_option(&mut args, "--limit")?,
                offset: take_i64_option(&mut args, "--offset")?,
            },
        }),
        "get" => Ok(BrainControlRequest::EpisodeGet {
            id: parse_positional_uuid(&args, 0, "episode UUID")?,
        }),
        "create" => Ok(BrainControlRequest::EpisodeCreate {
            input: CreateEpisodeInput {
                id: take_uuid_option(&mut args, "--id")?,
                title: take_option(&mut args, "--title")?
                    .ok_or_else(|| anyhow!("--title is required"))?,
                summary: take_option(&mut args, "--summary")?
                    .ok_or_else(|| anyhow!("--summary is required"))?,
                repository: take_option(&mut args, "--repo")?,
                collection_id: take_uuid_option(&mut args, "--collection")?,
                state: take_enum_option::<EpisodeState>(&mut args, "--state")?.unwrap_or_default(),
                evidence: take_json_option::<Vec<EpisodeEvidenceInput>>(
                    &mut args,
                    "--evidence-json",
                )?
                .unwrap_or_default(),
            },
        }),
        "append" | "update" => {
            let input = UpdateEpisodeInput {
                title: take_option(&mut args, "--title")?,
                summary: take_option(&mut args, "--summary")?,
                state: take_enum_option::<EpisodeState>(&mut args, "--state")?,
                append_evidence: take_json_option::<Vec<EpisodeEvidenceInput>>(
                    &mut args,
                    "--evidence-json",
                )?
                .unwrap_or_default(),
            };
            let id = parse_positional_uuid(&args, 0, "episode UUID")?;
            Ok(BrainControlRequest::EpisodeUpdate { id, input })
        }
        other => bail!("unknown episode subcommand: {other}"),
    }
}

fn parse_inquiry(mut args: Vec<String>) -> anyhow::Result<BrainControlRequest> {
    let Some(sub) = args.first().cloned() else {
        bail!("inquiry requires a subcommand: list, get, open, resolve");
    };
    args.remove(0);
    match sub.as_str() {
        "list" => Ok(BrainControlRequest::InquiryList {
            query: ListInquiriesQuery {
                repository: take_option(&mut args, "--repo")?,
                collection_id: take_uuid_option(&mut args, "--collection")?,
                status: take_enum_option::<InquiryStatus>(&mut args, "--status")?,
                priority: take_enum_option::<InquiryPriority>(&mut args, "--priority")?,
                q: take_option(&mut args, "--q")?.or_else(|| positional_joined(&args)),
                limit: take_i64_option(&mut args, "--limit")?,
                offset: take_i64_option(&mut args, "--offset")?,
            },
        }),
        "get" => Ok(BrainControlRequest::InquiryGet {
            id: parse_positional_uuid(&args, 0, "inquiry UUID")?,
        }),
        "open" => Ok(BrainControlRequest::InquiryOpen {
            input: OpenInquiryInput {
                id: take_uuid_option(&mut args, "--id")?,
                question: take_option(&mut args, "--question")?
                    .ok_or_else(|| anyhow!("--question is required"))?,
                context: take_option(&mut args, "--context")?.unwrap_or_default(),
                priority: take_enum_option::<InquiryPriority>(&mut args, "--priority")?
                    .unwrap_or_default(),
                repository: take_option(&mut args, "--repo")?,
                collection_id: take_uuid_option(&mut args, "--collection")?,
                applicability: take_repeated(&mut args, "--tag")?,
                evidence: take_json_option::<Vec<EvidenceInput>>(&mut args, "--evidence-json")?
                    .unwrap_or_default(),
            },
        }),
        "resolve" | "update" => {
            let status = take_enum_option::<InquiryStatus>(&mut args, "--status")?
                .or(Some(InquiryStatus::Resolved));
            let priority = take_enum_option::<InquiryPriority>(&mut args, "--priority")?;
            let resolution = take_option(&mut args, "--resolution")?;
            let resolved_memory_id = take_uuid_option(&mut args, "--memory")?;
            let append_evidence =
                take_json_option::<Vec<EvidenceInput>>(&mut args, "--evidence-json")?
                    .unwrap_or_default();
            let id = parse_positional_uuid(&args, 0, "inquiry UUID")?;
            Ok(BrainControlRequest::InquiryUpdate {
                id,
                input: UpdateInquiryInput {
                    status,
                    priority,
                    resolution,
                    resolved_memory_id,
                    append_evidence,
                },
            })
        }
        other => bail!("unknown inquiry subcommand: {other}"),
    }
}

fn parse_leads(mut args: Vec<String>) -> anyhow::Result<BrainControlRequest> {
    let repository = take_option(&mut args, "--repo")?;
    let hours = take_i64_option(&mut args, "--hours")?;
    let all = take_flag(&mut args, "--all");
    let limit = take_i64_option(&mut args, "--limit")?;
    let since = take_datetime_option(&mut args, "--since")?
        .or_else(|| hours.map(|h| Utc::now() - Duration::hours(h.max(1))));
    Ok(BrainControlRequest::Leads {
        query: LeadsQuery {
            repository,
            since,
            until: take_datetime_option(&mut args, "--until")?,
            only_unreviewed: !all,
            limit,
        },
    })
}

fn parse_activity(mut args: Vec<String>) -> anyhow::Result<BrainControlRequest> {
    let Some(sub) = args.first().cloned() else {
        bail!("activity requires a subcommand: search, open");
    };
    args.remove(0);
    match sub.as_str() {
        "search" => {
            let repository = take_option(&mut args, "--repo")?;
            let session_uuid = take_uuid_option(&mut args, "--session")?;
            let agent = take_option(&mut args, "--agent")?;
            let all = take_flag(&mut args, "--all");
            let limit = take_i64_option(&mut args, "--limit")?;
            let offset = take_i64_option(&mut args, "--offset")?;
            let query = positional_joined(&args);
            Ok(BrainControlRequest::ActivitySearch {
                query: ActivitySearchQuery {
                    repository,
                    session_uuid,
                    agent,
                    query,
                    include_reviewed: all.then_some(true),
                    since: None,
                    until: None,
                    limit,
                    offset,
                },
            })
        }
        "open" => {
            let offset = take_i64_option(&mut args, "--offset")?.unwrap_or(0);
            let session_uuid = parse_positional_uuid(&args, 0, "session UUID")?;
            let turn_id = args
                .get(1)
                .ok_or_else(|| anyhow!("turn_id is required"))?
                .parse::<i64>()
                .map_err(|_| anyhow!("invalid turn_id"))?;
            Ok(BrainControlRequest::OpenTurn {
                query: OpenTurnQuery {
                    session_uuid,
                    turn_id,
                    offset,
                },
            })
        }
        other => bail!("unknown activity subcommand: {other}"),
    }
}

async fn run_control(
    command: &str,
    request: BrainControlRequest,
    json: bool,
) -> anyhow::Result<i32> {
    let response = match call(ControlRequest::Brain(Box::new(request))).await {
        Ok(resp) => resp,
        Err(err) => {
            eprintln!("sulion brain: {err}");
            eprintln!("next: verify SULION_PTY_ID and SULION_CORRELATE_SOCK inside a Sulion PTY");
            return Ok(65);
        }
    };
    if !response.ok {
        eprintln!(
            "sulion brain: {}",
            response.error.as_deref().unwrap_or("request refused")
        );
        eprintln!("next: sulion brain help");
        return Ok(66);
    }
    let data = response.data.unwrap_or(Value::Null);
    display::print_formatted(command, &data, json)?;
    Ok(0)
}

fn take_flag(args: &mut Vec<String>, name: &str) -> bool {
    if let Some(pos) = args.iter().position(|a| a == name) {
        args.remove(pos);
        true
    } else {
        false
    }
}

fn take_option(args: &mut Vec<String>, name: &str) -> anyhow::Result<Option<String>> {
    let Some(pos) = args.iter().position(|a| a == name) else {
        return Ok(None);
    };
    args.remove(pos);
    if pos >= args.len() {
        bail!("{name} requires a value");
    }
    Ok(Some(args.remove(pos)))
}

fn take_repeated(args: &mut Vec<String>, name: &str) -> anyhow::Result<Vec<String>> {
    let mut values = Vec::new();
    while let Some(value) = take_option(args, name)? {
        values.push(value);
    }
    Ok(values)
}

fn take_uuid_option(args: &mut Vec<String>, name: &str) -> anyhow::Result<Option<Uuid>> {
    take_option(args, name)?
        .map(|s| Uuid::parse_str(&s).map_err(|_| anyhow!("invalid UUID for {name}")))
        .transpose()
}

fn take_i64_option(args: &mut Vec<String>, name: &str) -> anyhow::Result<Option<i64>> {
    take_option(args, name)?
        .map(|s| {
            s.parse::<i64>()
                .map_err(|_| anyhow!("invalid integer for {name}"))
        })
        .transpose()
}

fn take_datetime_option(
    args: &mut Vec<String>,
    name: &str,
) -> anyhow::Result<Option<DateTime<Utc>>> {
    take_option(args, name)?
        .map(|s| {
            DateTime::parse_from_rfc3339(&s)
                .map(|dt| dt.with_timezone(&Utc))
                .map_err(|_| anyhow!("invalid RFC3339 timestamp for {name}"))
        })
        .transpose()
}

fn take_enum_option<T: serde::de::DeserializeOwned>(
    args: &mut Vec<String>,
    name: &str,
) -> anyhow::Result<Option<T>> {
    take_option(args, name)?
        .map(|s| {
            serde_json::from_value(Value::String(s.clone()))
                .map_err(|_| anyhow!("invalid value '{s}' for {name}"))
        })
        .transpose()
}

fn take_json_option<T: serde::de::DeserializeOwned>(
    args: &mut Vec<String>,
    name: &str,
) -> anyhow::Result<Option<T>> {
    take_option(args, name)?
        .map(|s| serde_json::from_str(&s).map_err(|e| anyhow!("invalid JSON for {name}: {e}")))
        .transpose()
}

fn parse_positional_uuid(args: &[String], index: usize, label: &str) -> anyhow::Result<Uuid> {
    let raw = args
        .get(index)
        .ok_or_else(|| anyhow!("{label} is required"))?;
    Uuid::parse_str(raw).map_err(|_| anyhow!("invalid {label}: {raw}"))
}

fn positional_joined(args: &[String]) -> Option<String> {
    let joined = args.join(" ");
    let trimmed = joined.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn parse_candidates(mut args: Vec<String>) -> anyhow::Result<BrainControlRequest> {
    let repository = take_option(&mut args, "--repo")?;
    let min_similarity = take_option(&mut args, "--min-sim")?
        .map(|s| {
            s.parse::<f32>()
                .map_err(|_| anyhow!("invalid float for --min-sim"))
        })
        .transpose()?;
    let limit = take_i64_option(&mut args, "--limit")?;
    let include_reviewed = take_flag(&mut args, "--include-reviewed");
    Ok(BrainControlRequest::Candidates {
        query: crate::brain::reconcile::CandidateQuery {
            min_similarity,
            repository,
            limit,
            include_reviewed,
        },
    })
}

fn parse_feedback(mut args: Vec<String>) -> anyhow::Result<BrainControlRequest> {
    let verdict =
        take_enum_option::<crate::brain::effectiveness::RecallVerdict>(&mut args, "--verdict")?
            .ok_or_else(|| anyhow!("--verdict is required"))?;
    let recall_event_id = take_uuid_option(&mut args, "--event")?;
    let revision = take_i64_option(&mut args, "--revision")?;
    let note = take_option(&mut args, "--note")?.unwrap_or_default();
    let memory_id = parse_positional_uuid(&args, 0, "memory UUID")?;
    Ok(BrainControlRequest::Feedback {
        input: crate::brain::effectiveness::RecordFeedbackInput {
            recall_event_id,
            memory_id,
            revision,
            verdict,
            note,
        },
    })
}

fn single(args: &[String]) -> anyhow::Result<&str> {
    let [arg] = args else {
        bail!("expected one argument, see sulion brain help")
    };
    Ok(arg)
}
