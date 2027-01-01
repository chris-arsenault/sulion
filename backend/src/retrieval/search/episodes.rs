use std::collections::{HashMap, HashSet};

use super::super::plan_records::PlanMatch;
use super::*;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum EpisodeAnchor {
    Topic(Uuid, i32),
    Cluster(Uuid, i64),
    Single(ResultKey),
}

struct DirectEpisode {
    primary: SearchResult,
    complementary_turn_id: Option<i64>,
}

#[derive(Debug, sqlx::FromRow)]
struct TopicRangeRow {
    session_uuid: Uuid,
    first_turn: i32,
    turn_ids: Vec<i64>,
}

#[derive(Debug, sqlx::FromRow)]
struct TurnOrdRow {
    session_uuid: Uuid,
    turn_id: i64,
    turn_ord: i32,
}

#[derive(Debug, sqlx::FromRow)]
struct HydratedTurnRow {
    session_uuid: Uuid,
    turn_id: i64,
    start_timestamp: DateTime<Utc>,
    user_prompt_text: Option<String>,
    assistant_text: Option<String>,
}

pub(super) async fn fetch_brain_guidance(
    state: &RetrievalState,
    filters: &SearchFilters,
    q: &str,
    query_vector: Option<&[f32]>,
) -> Result<Vec<BrainGuidanceHit>, RetrievalError> {
    let vector_lit = query_vector.map(vector_literal);
    let semantic = vector_lit.as_deref().map(|v| {
        (
            v,
            state.config.embedding_model.as_str(),
            state.config.semantic_min_score,
        )
    });
    let query = crate::brain::EffectiveQuery {
        repository: filters
            .context
            .repo
            .clone()
            .filter(|_| filters.context.scope != "all"),
        collection_id: None,
        applicability: Vec::new(),
        q: Some(q.to_string()),
        limit: Some(5),
        log_recall: Some(false),
    };
    let effective =
        match crate::brain::effective_knowledge_with_options(&state.pool, query, semantic, None)
            .await
        {
            Ok(effective) => effective,
            Err(
                crate::brain::Error::Invalid(_)
                | crate::brain::Error::NotFound
                | crate::brain::Error::Conflict,
            ) => {
                return Ok(Vec::new());
            }
            Err(crate::brain::Error::Storage(db)) => return Err(db.into()),
        };

    Ok(effective
        .mandatory
        .into_iter()
        .chain(effective.relevant)
        .map(|mem| BrainGuidanceHit {
            memory_id: mem.knowledge.memory_id,
            revision: mem.knowledge.revision,
            kind: mem.knowledge.kind,
            authority: mem.knowledge.authority,
            mandatory: mem.knowledge.mandatory,
            title: mem.knowledge.title,
            snippet: snippet(&mem.knowledge.body),
            score: mem.score,
            conflicts: mem.conflicts.0,
        })
        .collect())
}

pub(super) async fn compose_episode_results(
    pool: &Pool,
    filters: &SearchFilters,
    mut plan_matches: Vec<PlanMatch>,
    mut topic_hits: Vec<SearchHit>,
    mut raw_transcript: Vec<SearchResult>,
) -> Result<(Vec<PlanMatch>, Vec<SearchHit>, Vec<SearchResult>), RetrievalError> {
    let limit = filters.limit.max(1) as usize;
    let plan_cap = (limit / 2).max(1);
    let is_tool_filtered = filters.tool_category.is_some()
        || filters.tool_name.is_some()
        || filters.include.iter().any(|kind| kind.is_tool());

    sort_transcript(&mut raw_transcript);
    let deduped = dedupe_transcript_turns(raw_transcript, is_tool_filtered);

    let skip_plan_turns: HashSet<(Uuid, i64)> = if !filters.user_only && !is_tool_filtered {
        plan_matches
            .iter()
            .take(plan_cap)
            .filter_map(|p| p.agent_session_uuid.zip(p.turn_id))
            .collect()
    } else {
        HashSet::new()
    };

    let filtered_direct: Vec<SearchResult> = deduped
        .into_iter()
        .filter(|item| {
            item.turn_id
                .map(|tid| !skip_plan_turns.contains(&(item.agent_session_uuid, tid)))
                .unwrap_or(true)
        })
        .collect();

    let grouped = if filters.user_only || is_tool_filtered {
        filtered_direct
            .into_iter()
            .map(|primary| DirectEpisode {
                primary,
                complementary_turn_id: None,
            })
            .collect()
    } else {
        group_direct_episodes(pool, filtered_direct).await?
    };

    let ordered_direct = apply_session_cap(grouped, filters.context.scope == "session");
    let (plan_count, topic_count, direct_count) = allocate_budget(
        limit,
        plan_matches.len(),
        topic_hits.len(),
        ordered_direct.len(),
    );

    plan_matches.truncate(plan_count);
    topic_hits.truncate(topic_count);
    let mut selected_direct: Vec<DirectEpisode> =
        ordered_direct.into_iter().take(direct_count).collect();

    // If refilled plans beyond `plan_cap` surface the exact winning turn of a
    // single-turn direct hit, drop the redundant direct duplicate.
    if plan_count > plan_cap && !filters.user_only && !is_tool_filtered {
        let extra_plan_turns: HashSet<(Uuid, i64)> = plan_matches[plan_cap..]
            .iter()
            .filter_map(|p| p.agent_session_uuid.zip(p.turn_id))
            .collect();
        selected_direct.retain(|ep| {
            ep.complementary_turn_id.is_some()
                || ep
                    .primary
                    .turn_id
                    .map(|tid| !extra_plan_turns.contains(&(ep.primary.agent_session_uuid, tid)))
                    .unwrap_or(true)
        });
    }

    hydrate_direct_episodes(pool, &mut selected_direct).await?;
    let transcript = selected_direct.into_iter().map(|ep| ep.primary).collect();
    Ok((plan_matches, topic_hits, transcript))
}

fn sort_transcript(results: &mut [SearchResult]) {
    results.sort_by(|left, right| {
        right
            .score
            .partial_cmp(&left.score)
            .unwrap_or(Ordering::Equal)
            .then_with(|| right.timestamp.cmp(&left.timestamp))
    });
}

fn dedupe_transcript_turns(
    results: Vec<SearchResult>,
    is_tool_filtered: bool,
) -> Vec<SearchResult> {
    if is_tool_filtered {
        let mut seen = HashSet::new();
        return results
            .into_iter()
            .filter(|r| seen.insert(ResultKey::from_result(r)))
            .collect();
    }
    let mut seen_turns: HashSet<(Uuid, i64)> = HashSet::new();
    let mut seen_unturned: HashSet<ResultKey> = HashSet::new();
    let mut out = Vec::with_capacity(results.len());
    for item in results {
        let keep = match item.turn_id {
            Some(turn_id) => seen_turns.insert((item.agent_session_uuid, turn_id)),
            None => seen_unturned.insert(ResultKey::from_result(&item)),
        };
        if keep {
            out.push(item);
        }
    }
    out
}

async fn group_direct_episodes(
    pool: &Pool,
    results: Vec<SearchResult>,
) -> Result<Vec<DirectEpisode>, RetrievalError> {
    if results.is_empty() {
        return Ok(Vec::new());
    }
    let topic_map = load_topic_anchors(pool, &results).await?;
    let turn_ords = load_unindexed_turn_ords(pool, &results, &topic_map).await?;
    let cluster_map = build_unindexed_clusters(&results, &topic_map, &turn_ords);

    let mut groups: HashMap<EpisodeAnchor, Vec<SearchResult>> = HashMap::new();
    let mut order: Vec<EpisodeAnchor> = Vec::new();
    for item in results {
        let anchor = match item.turn_id {
            Some(turn_id) => {
                let key = (item.agent_session_uuid, turn_id);
                if let Some(&first_turn) = topic_map.get(&key) {
                    EpisodeAnchor::Topic(item.agent_session_uuid, first_turn)
                } else if let Some(&cluster_id) = cluster_map.get(&key) {
                    EpisodeAnchor::Cluster(item.agent_session_uuid, cluster_id)
                } else {
                    EpisodeAnchor::Single(ResultKey::from_result(&item))
                }
            }
            None => EpisodeAnchor::Single(ResultKey::from_result(&item)),
        };
        if !groups.contains_key(&anchor) {
            order.push(anchor.clone());
        }
        groups.entry(anchor).or_default().push(item);
    }

    let mut episodes = Vec::with_capacity(order.len());
    for anchor in order {
        let mut items = groups.remove(&anchor).unwrap_or_default();
        if items.is_empty() {
            continue;
        }
        sort_transcript(&mut items);
        let mut iter = items.into_iter();
        let primary = iter.next().unwrap();
        let complementary_turn_id = primary.turn_id.and_then(|primary_tid| {
            iter.find_map(|cand| cand.turn_id.filter(|&tid| tid != primary_tid))
        });
        episodes.push(DirectEpisode {
            primary,
            complementary_turn_id,
        });
    }
    episodes.sort_by(|left, right| {
        right
            .primary
            .score
            .partial_cmp(&left.primary.score)
            .unwrap_or(Ordering::Equal)
            .then_with(|| right.primary.timestamp.cmp(&left.primary.timestamp))
    });
    Ok(episodes)
}

async fn load_topic_anchors(
    pool: &Pool,
    results: &[SearchResult],
) -> Result<HashMap<(Uuid, i64), i32>, RetrievalError> {
    let sessions: Vec<Uuid> = results
        .iter()
        .filter(|r| r.turn_id.is_some())
        .map(|r| r.agent_session_uuid)
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    if sessions.is_empty() {
        return Ok(HashMap::new());
    }
    let rows: Vec<TopicRangeRow> = sqlx::query_as(
        "SELECT t.session_uuid, t.first_turn, t.turn_ids \
           FROM session_topics t \
           JOIN closed_topic_sessions s USING (session_uuid, generation, revision) \
           JOIN visible_sessions($2) vs ON vs.session_uuid = t.session_uuid \
          WHERE t.session_uuid = ANY($1) \
          ORDER BY t.session_uuid, t.first_turn",
    )
    .bind(&sessions)
    .bind(crate::tenant::current())
    .fetch_all(pool)
    .await?;

    let mut anchors = HashMap::new();
    for row in rows {
        for turn_id in row.turn_ids {
            anchors
                .entry((row.session_uuid, turn_id))
                .or_insert(row.first_turn);
        }
    }
    Ok(anchors)
}

async fn load_unindexed_turn_ords(
    pool: &Pool,
    results: &[SearchResult],
    topic_map: &HashMap<(Uuid, i64), i32>,
) -> Result<HashMap<(Uuid, i64), i32>, RetrievalError> {
    let mut req_sessions = Vec::new();
    let mut req_turns = Vec::new();
    let mut seen: HashSet<(Uuid, i64)> = HashSet::new();
    for item in results {
        if let Some(turn_id) = item.turn_id {
            let key = (item.agent_session_uuid, turn_id);
            if !topic_map.contains_key(&key) && seen.insert(key) {
                req_sessions.push(item.agent_session_uuid);
                req_turns.push(turn_id);
            }
        }
    }
    if req_sessions.is_empty() {
        return Ok(HashMap::new());
    }
    let rows: Vec<TurnOrdRow> = sqlx::query_as(
        "SELECT tt.session_uuid, tt.turn_id, tt.turn_ord \
           FROM unnest($1::UUID[], $2::BIGINT[]) AS req(session_uuid, turn_id) \
           JOIN visible_sessions($3) cs ON cs.session_uuid = req.session_uuid \
           JOIN timeline_turns tt \
             ON tt.session_uuid = req.session_uuid AND tt.turn_id = req.turn_id",
    )
    .bind(&req_sessions)
    .bind(&req_turns)
    .bind(crate::tenant::current())
    .fetch_all(pool)
    .await?;

    Ok(rows
        .into_iter()
        .map(|row| ((row.session_uuid, row.turn_id), row.turn_ord))
        .collect())
}

fn build_unindexed_clusters(
    results: &[SearchResult],
    topic_map: &HashMap<(Uuid, i64), i32>,
    turn_ords: &HashMap<(Uuid, i64), i32>,
) -> HashMap<(Uuid, i64), i64> {
    let mut by_session: HashMap<Uuid, Vec<(i32, i64)>> = HashMap::new();
    for item in results {
        if let Some(turn_id) = item.turn_id {
            let key = (item.agent_session_uuid, turn_id);
            if !topic_map.contains_key(&key) {
                if let Some(&ord) = turn_ords.get(&key) {
                    by_session
                        .entry(item.agent_session_uuid)
                        .or_default()
                        .push((ord, turn_id));
                }
            }
        }
    }
    let mut clusters = HashMap::new();
    for (session_uuid, mut turns) in by_session {
        turns.sort_unstable();
        turns.dedup();
        let mut cluster_start_ord = 0i32;
        let mut prev_ord = 0i32;
        for (idx, (ord, turn_id)) in turns.into_iter().enumerate() {
            if idx == 0 || ord - prev_ord > 2 || ord - cluster_start_ord > 5 {
                cluster_start_ord = ord;
            }
            clusters.insert((session_uuid, turn_id), cluster_start_ord as i64);
            prev_ord = ord;
        }
    }
    clusters
}

fn apply_session_cap(
    episodes: Vec<DirectEpisode>,
    single_session_scope: bool,
) -> Vec<DirectEpisode> {
    if single_session_scope {
        return episodes;
    }
    let distinct_sessions: HashSet<Uuid> = episodes
        .iter()
        .map(|ep| ep.primary.agent_session_uuid)
        .collect();
    if distinct_sessions.len() <= 1 {
        return episodes;
    }
    let mut counts: HashMap<Uuid, usize> = HashMap::new();
    let mut primary = Vec::with_capacity(episodes.len());
    let mut overflow = Vec::new();
    for ep in episodes {
        let count = counts.entry(ep.primary.agent_session_uuid).or_insert(0);
        if *count < 2 {
            *count += 1;
            primary.push(ep);
        } else {
            overflow.push(ep);
        }
    }
    primary.extend(overflow);
    primary
}

fn allocate_budget(
    limit: usize,
    plan_avail: usize,
    topic_avail: usize,
    direct_avail: usize,
) -> (usize, usize, usize) {
    let plan_cap = (limit / 2).max(1);
    let mut plans = plan_avail.min(plan_cap);
    let rem = limit.saturating_sub(plans);
    let topics = if direct_avail > 0 && limit >= 2 {
        topic_avail.min(2).min(rem.saturating_sub(1))
    } else {
        topic_avail.min(2).min(rem)
    };
    let rem = rem.saturating_sub(topics);
    let direct = direct_avail.min(rem);
    let unused = rem.saturating_sub(direct);
    if unused > 0 && plan_avail > plans {
        plans += (plan_avail - plans).min(unused);
    }
    (plans, topics, direct)
}

async fn hydrate_direct_episodes(
    pool: &Pool,
    episodes: &mut [DirectEpisode],
) -> Result<(), RetrievalError> {
    let mut req_sessions = Vec::new();
    let mut req_turns = Vec::new();
    let mut requested: HashSet<(Uuid, i64)> = HashSet::new();
    for ep in episodes.iter() {
        if let (Some(t1), Some(t2)) = (ep.primary.turn_id, ep.complementary_turn_id) {
            for tid in [t1, t2] {
                if requested.insert((ep.primary.agent_session_uuid, tid)) {
                    req_sessions.push(ep.primary.agent_session_uuid);
                    req_turns.push(tid);
                }
            }
        }
    }
    if req_sessions.is_empty() {
        return Ok(());
    }
    let rows: Vec<HydratedTurnRow> = sqlx::query_as(
        "SELECT tt.session_uuid, tt.turn_id, tt.start_timestamp, \
                tt.user_prompt_text, \
                COALESCE( \
                    NULLIF(trim( \
                        (SELECT left(string_agg(b.text, E'\n' ORDER BY e.byte_offset, b.ord), 8000) \
                           FROM events e \
                           JOIN event_blocks b \
                             ON b.session_uuid = e.session_uuid AND b.byte_offset = e.byte_offset \
                          WHERE cs.purged_at IS NULL \
                            AND e.session_uuid = tt.session_uuid \
                            AND e.speaker = 'assistant' \
                            AND b.kind = 'text' \
                            AND b.text IS NOT NULL \
                            AND e.timestamp >= tt.start_timestamp \
                            AND e.timestamp <= tt.end_timestamp) \
                    ), ''), \
                    NULLIF(trim(left(tt.markdown, 8000)), '') \
                ) AS assistant_text \
           FROM unnest($1::UUID[], $2::BIGINT[]) AS req(session_uuid, turn_id) \
           JOIN visible_sessions($3) cs ON cs.session_uuid = req.session_uuid \
           JOIN timeline_turns tt \
             ON tt.session_uuid = req.session_uuid AND tt.turn_id = req.turn_id",
    )
    .bind(&req_sessions)
    .bind(&req_turns)
    .bind(crate::tenant::current())
    .fetch_all(pool)
    .await?;

    let by_key: HashMap<(Uuid, i64), HydratedTurnRow> = rows
        .into_iter()
        .map(|row| ((row.session_uuid, row.turn_id), row))
        .collect();

    for ep in episodes.iter_mut() {
        let (Some(t1), Some(t2)) = (ep.primary.turn_id, ep.complementary_turn_id) else {
            continue;
        };
        let mut pair: Vec<&HydratedTurnRow> = [t1, t2]
            .into_iter()
            .filter_map(|tid| by_key.get(&(ep.primary.agent_session_uuid, tid)))
            .collect();
        if pair.len() < 2 {
            continue;
        }
        pair.sort_by_key(|row| (row.start_timestamp, row.turn_id));
        ep.primary.episode_turns = pair
            .into_iter()
            .map(|row| EpisodeTurn {
                agent_session_uuid: row.session_uuid,
                turn_id: row.turn_id,
                timestamp: Some(row.start_timestamp),
                user_prompt: clean_snippet(row.user_prompt_text.as_deref()),
                assistant_response: clean_snippet(row.assistant_text.as_deref()),
                provenance_kinds: Vec::new(),
            })
            .collect();
    }
    Ok(())
}

pub(in crate::retrieval) fn clean_snippet(text: Option<&str>) -> Option<String> {
    text.map(str::trim).filter(|s| !s.is_empty()).map(snippet)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budget_reserves_room_for_direct_hits_and_refills_unused_slots() {
        // Plans never crowd out direct hits when direct hits exist.
        assert_eq!(allocate_budget(10, 8, 3, 10), (5, 2, 3));
        assert_eq!(allocate_budget(10, 1, 0, 10), (1, 0, 9));
        // Unused direct slots refill back to distinct plans.
        assert_eq!(allocate_budget(10, 8, 0, 2), (8, 0, 2));
        assert_eq!(allocate_budget(10, 8, 0, 0), (8, 0, 0));
        // Small limits still reserve at least 1 direct slot when limit >= 2.
        assert_eq!(allocate_budget(3, 3, 2, 3), (1, 1, 1));
        assert_eq!(allocate_budget(2, 2, 2, 2), (1, 0, 1));
    }

    #[test]
    fn unindexed_clusters_group_adjacent_turns_and_split_distant_turns() {
        let s = Uuid::new_v4();
        let make = |turn_id: i64| SearchResult {
            source_kind: "assistant_text".to_string(),
            score: 1.0,
            lexical_score: Some(1.0),
            semantic_score: None,
            repo: Some("sulion".to_string()),
            agent_session_uuid: s,
            agent: "claude-code".to_string(),
            pty_session_id: None,
            turn_id: Some(turn_id),
            operation_ord: None,
            byte_offset: Some(turn_id),
            block_ord: Some(0),
            timestamp: None,
            preview: String::new(),
            snippet: String::new(),
            tool: None,
            evidence: None,
            archived: false,
            episode_turns: Vec::new(),
            related_links: Vec::new(),
            exact_match: false,
        };
        let results = vec![make(1024), make(4890), make(50000), make(55000)];
        let turn_ords: HashMap<(Uuid, i64), i32> = [
            ((s, 1024), 0),
            ((s, 4890), 1),
            ((s, 50000), 10),
            ((s, 55000), 11),
        ]
        .into_iter()
        .collect();
        let clusters = build_unindexed_clusters(&results, &HashMap::new(), &turn_ords);
        assert_eq!(clusters[&(s, 1024)], clusters[&(s, 4890)]);
        assert_eq!(clusters[&(s, 50000)], clusters[&(s, 55000)]);
        assert_ne!(clusters[&(s, 1024)], clusters[&(s, 50000)]);
    }
}
