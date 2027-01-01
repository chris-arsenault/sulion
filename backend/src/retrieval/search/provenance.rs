use std::collections::HashMap;

use super::*;

const MAX_EXPANDED_HITS: usize = 5;
const MAX_LINKS_PER_HIT: usize = 4;

#[derive(Debug, sqlx::FromRow)]
struct OneHopRow {
    hit_idx: i32,
    via: String,
    label: String,
    plan_id: Option<Uuid>,
    agent_session_uuid: Option<Uuid>,
    turn_id: Option<i64>,
    file_path: Option<String>,
}

pub(super) async fn attach_one_hop_links(
    pool: &Pool,
    filters: &SearchFilters,
    results: &mut [SearchHit],
) -> Result<(), RetrievalError> {
    if filters.context.scope == "session" {
        return Ok(());
    }
    let mut hit_indices: Vec<i32> = Vec::new();
    let mut plan_ids: Vec<Option<Uuid>> = Vec::new();
    let mut session_uuids: Vec<Option<Uuid>> = Vec::new();
    let mut turn_ids: Vec<Option<i64>> = Vec::new();

    for (idx, hit) in results.iter().enumerate() {
        if hit_indices.len() >= MAX_EXPANDED_HITS {
            break;
        }
        match hit {
            SearchHit::Plan { matched, .. } => {
                hit_indices.push(idx as i32);
                plan_ids.push(Some(matched.plan_id));
                session_uuids.push(matched.agent_session_uuid);
                turn_ids.push(matched.turn_id);
            }
            SearchHit::Transcript(tr) => {
                hit_indices.push(idx as i32);
                plan_ids.push(None);
                session_uuids.push(Some(tr.agent_session_uuid));
                turn_ids.push(tr.turn_id);
            }
            SearchHit::Topics { .. } => {}
        }
    }

    if hit_indices.is_empty() {
        return Ok(());
    }

    let repo = filters
        .context
        .repo
        .as_deref()
        .filter(|_| filters.context.scope == "repo");
    let rows: Vec<OneHopRow> = sqlx::query_as(include_str!("provenance_one_hop.sql"))
        .bind(&hit_indices)
        .bind(&plan_ids)
        .bind(&session_uuids)
        .bind(&turn_ids)
        .bind(crate::tenant::current())
        .bind(repo)
        .bind(filters.since)
        .bind(filters.until)
        .fetch_all(pool)
        .await?;

    let mut by_hit: HashMap<usize, Vec<ProvenanceLink>> = HashMap::new();
    for row in rows {
        let Some(via) = static_via(&row.via) else {
            continue;
        };
        let links = by_hit.entry(row.hit_idx as usize).or_default();
        if links.len() >= MAX_LINKS_PER_HIT {
            continue;
        }
        links.push(ProvenanceLink {
            via,
            label: row.label,
            plan_id: row.plan_id,
            agent_session_uuid: row.agent_session_uuid,
            turn_id: row.turn_id,
            file_path: row.file_path,
        });
    }

    for (idx, links) in by_hit {
        if let Some(hit) = results.get_mut(idx) {
            match hit {
                SearchHit::Plan { matched, .. } => matched.related_links = links,
                SearchHit::Transcript(tr) => tr.related_links = links,
                SearchHit::Topics { .. } => {}
            }
        }
    }
    Ok(())
}

fn static_via(value: &str) -> Option<&'static str> {
    match value {
        "branch" => Some("branch"),
        "child_session" => Some("child_session"),
        "shared_file" => Some("shared_file"),
        _ => None,
    }
}
