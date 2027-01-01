use super::search::{
    candidate_limit, clean_snippet, rrf_contribution, EpisodeTurn, ProvenanceLink, RelatedBranch,
};
use super::*;
use crate::plans::{self, PlanEventView, PlanView};

#[derive(Debug, Serialize)]
pub(super) struct PlanMatch {
    pub(super) plan_id: Uuid,
    repo: String,
    title: String,
    summary: String,
    status: String,
    pub(super) root_plan_id: Uuid,
    phase_id: Option<Uuid>,
    phase_title: Option<String>,
    pub(super) agent_session_uuid: Option<Uuid>,
    pub(super) turn_id: Option<i64>,
    score: f32,
    #[serde(skip_serializing_if = "Option::is_none")]
    matched_via: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    provenance_kinds: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    user_prompt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    assistant_response: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    linked_turn_count: Option<i64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) related_branches: Vec<RelatedBranch>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) episode_turns: Vec<EpisodeTurn>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) related_links: Vec<ProvenanceLink>,
}

pub(super) struct PlanSearch<'a> {
    pub(super) text: &'a str,
    pub(super) query_vector: Option<&'a [f32]>,
    pub(super) embedding_model: &'a str,
    pub(super) semantic_min_score: f32,
    pub(super) repo: Option<&'a str>,
    pub(super) session: Option<Uuid>,
    pub(super) since: Option<DateTime<Utc>>,
    pub(super) until: Option<DateTime<Utc>>,
    pub(super) matching_turns: Vec<(Uuid, i64, f32)>,
    pub(super) limit: i64,
    pub(super) lexical: bool,
    pub(super) agent: Option<&'a str>,
    pub(super) model: Option<&'a str>,
}

#[derive(Debug, sqlx::FromRow)]
struct PlanCandidateRow {
    plan_id: Uuid,
    repo: String,
    title: String,
    summary: String,
    status: String,
    root_plan_id: Uuid,
    phase_id: Option<Uuid>,
    phase_title: Option<String>,
    agent_session_uuid: Option<Uuid>,
    turn_id: Option<i64>,
    #[allow(dead_code)]
    score: f32,
    matched_via: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
struct RecoveredTurnRow {
    plan_id: Uuid,
    session_uuid: Uuid,
    turn_id: i64,
    matches_phase: bool,
    has_direct_kind: bool,
    phase_has_direct_kind: bool,
    kinds: Vec<String>,
    phase_kinds: Vec<String>,
    start_timestamp: DateTime<Utc>,
    user_prompt_text: Option<String>,
    assistant_text: Option<String>,
    lex_score: f32,
    sem_score: Option<f32>,
}

struct FusedPlan {
    row: PlanCandidateRow,
    rrf_score: f32,
    direct_rank: Option<usize>,
    hinted_turn: Option<(Uuid, i64)>,
}

pub(super) async fn find_plans(
    pool: &Pool,
    query: PlanSearch<'_>,
) -> Result<Vec<PlanMatch>, RetrievalError> {
    if !query.lexical && query.query_vector.is_none() && query.matching_turns.is_empty() {
        return Ok(Vec::new());
    }
    let tenant = crate::tenant::current();
    let pool_limit = candidate_limit(query.limit);
    let vector_lit = query.query_vector.map(vector_literal);

    let lexical_hits = if query.lexical {
        lexical_plan_search(pool, &query, pool_limit, &tenant).await?
    } else {
        Vec::new()
    };
    let semantic_hits = if let Some(vec_lit) = vector_lit.as_deref() {
        semantic_plan_search(pool, &query, vec_lit, pool_limit, &tenant).await?
    } else {
        Vec::new()
    };
    let turn_hits = if !query.matching_turns.is_empty() {
        turn_plan_search(pool, &query, pool_limit, &tenant).await?
    } else {
        Vec::new()
    };

    let mut fused = fuse_plan_hits(lexical_hits, semantic_hits, turn_hits);
    fused.truncate(pool_limit as usize);
    if fused.is_empty() {
        return Ok(Vec::new());
    }

    let mut turns_by_plan =
        recover_plan_turns(pool, &fused, &query, vector_lit.as_deref(), &tenant).await?;

    let groups = collapse_by_root_plan(fused, &mut turns_by_plan, &query);
    let display_limit = query.limit.max(0) as usize;
    let out = groups
        .into_iter()
        .take(display_limit)
        .map(|group| build_plan_match(group, query.semantic_min_score))
        .collect();
    Ok(out)
}

struct RootPlanGroup {
    primary: FusedPlan,
    primary_turns: Vec<RecoveredTurnRow>,
    branch_turns: Vec<RecoveredTurnRow>,
    related_branches: Vec<RelatedBranch>,
}

fn collapse_by_root_plan(
    fused: Vec<FusedPlan>,
    turns_by_plan: &mut HashMap<Uuid, Vec<RecoveredTurnRow>>,
    query: &PlanSearch<'_>,
) -> Vec<RootPlanGroup> {
    let mut order: Vec<Uuid> = Vec::new();
    let mut by_root: HashMap<Uuid, RootPlanGroup> = HashMap::new();
    let require_turns = query.agent.is_some() || query.model.is_some();

    for item in fused {
        let turns = turns_by_plan.remove(&item.row.plan_id).unwrap_or_default();
        if require_turns && turns.is_empty() {
            continue;
        }
        let root_id = item.row.root_plan_id;
        if let Some(group) = by_root.get_mut(&root_id) {
            let plan_id = item.row.plan_id;
            if plan_id != group.primary.row.plan_id
                && !group.related_branches.iter().any(|b| b.plan_id == plan_id)
            {
                group.related_branches.push(RelatedBranch {
                    plan_id,
                    title: item.row.title,
                    status: item.row.status,
                    phase_id: item.row.phase_id,
                    phase_title: item.row.phase_title,
                });
            }
            group.branch_turns.extend(turns);
        } else {
            order.push(root_id);
            by_root.insert(
                root_id,
                RootPlanGroup {
                    primary: item,
                    primary_turns: turns,
                    branch_turns: Vec::new(),
                    related_branches: Vec::new(),
                },
            );
        }
    }

    order
        .into_iter()
        .filter_map(|root_id| by_root.remove(&root_id))
        .collect()
}

fn build_plan_match(group: RootPlanGroup, semantic_min_score: f32) -> PlanMatch {
    let item = group.primary;
    let has_matched_phase = item.row.phase_id.is_some();
    let mut distinct_turns: Vec<RecoveredTurnRow> = Vec::new();
    let mut seen_turns: HashSet<(Uuid, i64)> = HashSet::new();
    for turn in group.primary_turns.iter().chain(group.branch_turns.iter()) {
        if seen_turns.insert((turn.session_uuid, turn.turn_id)) {
            distinct_turns.push(turn.clone());
        }
    }
    let linked_turn_count = (!distinct_turns.is_empty()).then_some(distinct_turns.len() as i64);
    let primary_pool = if !group.primary_turns.is_empty() {
        group.primary_turns
    } else {
        group.branch_turns
    };
    let best = pick_best_turn(primary_pool, has_matched_phase, item.hinted_turn);
    let episode_turns = best
        .as_ref()
        .map(|primary_turn| {
            build_plan_episode_turns(
                primary_turn,
                &distinct_turns,
                has_matched_phase,
                semantic_min_score,
            )
        })
        .unwrap_or_default();

    let (agent_session_uuid, turn_id, provenance_kinds, user_prompt, assistant_response) =
        if let Some(turn) = best {
            let kinds = turn_kinds(&turn);
            let prompt = clean_snippet(turn.user_prompt_text.as_deref());
            let reply = clean_snippet(turn.assistant_text.as_deref());
            (
                Some(turn.session_uuid),
                Some(turn.turn_id),
                kinds,
                prompt,
                reply,
            )
        } else {
            (
                item.row.agent_session_uuid,
                item.row.turn_id,
                Vec::new(),
                None,
                None,
            )
        };

    PlanMatch {
        plan_id: item.row.plan_id,
        repo: item.row.repo,
        title: item.row.title,
        summary: item.row.summary,
        status: item.row.status,
        root_plan_id: item.row.root_plan_id,
        phase_id: item.row.phase_id,
        phase_title: item.row.phase_title,
        agent_session_uuid,
        turn_id,
        score: item.rrf_score,
        matched_via: Some(item.row.matched_via),
        provenance_kinds,
        user_prompt,
        assistant_response,
        linked_turn_count,
        related_branches: group.related_branches,
        episode_turns,
        related_links: Vec::new(),
    }
}

fn turn_kinds(turn: &RecoveredTurnRow) -> Vec<String> {
    if turn.matches_phase && !turn.phase_kinds.is_empty() {
        turn.phase_kinds.clone()
    } else {
        turn.kinds.clone()
    }
}

fn turn_is_direct(turn: &RecoveredTurnRow) -> bool {
    if turn.matches_phase {
        turn.phase_has_direct_kind
    } else {
        turn.has_direct_kind
    }
}

fn build_plan_episode_turns(
    primary: &RecoveredTurnRow,
    all_turns: &[RecoveredTurnRow],
    has_matched_phase: bool,
    semantic_min_score: f32,
) -> Vec<EpisodeTurn> {
    let best_direct = turn_is_direct(primary);
    let complementary = all_turns
        .iter()
        .filter(|cand| (cand.session_uuid, cand.turn_id) != (primary.session_uuid, primary.turn_id))
        .filter(|cand| {
            clean_snippet(cand.user_prompt_text.as_deref()).is_some()
                || clean_snippet(cand.assistant_text.as_deref()).is_some()
        })
        .max_by(|left, right| {
            compare_complementary_turn(
                left,
                right,
                primary,
                best_direct,
                has_matched_phase,
                semantic_min_score,
            )
        });
    let Some(other) = complementary else {
        return Vec::new();
    };
    let mut pair = [primary, other];
    pair.sort_by_key(|t| (t.start_timestamp, t.session_uuid, t.turn_id));
    pair.into_iter()
        .map(|t| EpisodeTurn {
            agent_session_uuid: t.session_uuid,
            turn_id: t.turn_id,
            timestamp: Some(t.start_timestamp),
            user_prompt: clean_snippet(t.user_prompt_text.as_deref()),
            assistant_response: clean_snippet(t.assistant_text.as_deref()),
            provenance_kinds: turn_kinds(t),
        })
        .collect()
}

fn compare_complementary_turn(
    left: &RecoveredTurnRow,
    right: &RecoveredTurnRow,
    primary: &RecoveredTurnRow,
    primary_direct: bool,
    has_matched_phase: bool,
    semantic_min_score: f32,
) -> Ordering {
    let left_relevant =
        left.lex_score > 0.0 || left.sem_score.is_some_and(|s| s >= semantic_min_score);
    let right_relevant =
        right.lex_score > 0.0 || right.sem_score.is_some_and(|s| s >= semantic_min_score);
    let phase_cmp = if has_matched_phase {
        left.matches_phase.cmp(&right.matches_phase)
    } else {
        Ordering::Equal
    };
    let left_diff_role = turn_is_direct(left) != primary_direct;
    let right_diff_role = turn_is_direct(right) != primary_direct;
    let left_rel = left.lex_score + left.sem_score.unwrap_or(0.0).max(0.0);
    let right_rel = right.lex_score + right.sem_score.unwrap_or(0.0).max(0.0);
    let time_cmp = if primary_direct {
        let left_earlier = left.start_timestamp < primary.start_timestamp;
        let right_earlier = right.start_timestamp < primary.start_timestamp;
        left_earlier
            .cmp(&right_earlier)
            .then_with(|| right.start_timestamp.cmp(&left.start_timestamp))
    } else {
        let left_later = left.start_timestamp > primary.start_timestamp;
        let right_later = right.start_timestamp > primary.start_timestamp;
        left_later
            .cmp(&right_later)
            .then_with(|| left.start_timestamp.cmp(&right.start_timestamp))
    };

    left_relevant
        .cmp(&right_relevant)
        .then_with(|| phase_cmp)
        .then_with(|| left_diff_role.cmp(&right_diff_role))
        .then_with(|| left_rel.partial_cmp(&right_rel).unwrap_or(Ordering::Equal))
        .then_with(|| time_cmp)
        .then_with(|| left.turn_id.cmp(&right.turn_id))
}

async fn lexical_plan_search(
    pool: &Pool,
    query: &PlanSearch<'_>,
    limit: i64,
    tenant: &str,
) -> Result<Vec<PlanCandidateRow>, RetrievalError> {
    Ok(sqlx::query_as(include_str!("plan_search.sql"))
        .bind(query.text)
        .bind(query.repo)
        .bind(query.session)
        .bind(query.since)
        .bind(query.until)
        .bind(limit)
        .bind(query.agent)
        .bind(query.model)
        .bind(tenant)
        .fetch_all(pool)
        .await?)
}

async fn semantic_plan_search(
    pool: &Pool,
    query: &PlanSearch<'_>,
    vector_lit: &str,
    limit: i64,
    tenant: &str,
) -> Result<Vec<PlanCandidateRow>, RetrievalError> {
    Ok(sqlx::query_as(
        "WITH catalog AS MATERIALIZED ( \
             SELECT * FROM visible_plans($10) p WHERE $4::TEXT IS NULL OR p.repo_name = $4 \
         ), scored AS ( \
             SELECT p.id AS plan_id, p.repo_name AS repo, p.title, p.summary, p.status, \
                    p.root_plan_id, pe.phase_id, ph.title AS phase_title, \
                    (1.0 - (pe.embedding_vector <=> $1::vector))::REAL AS score, \
                    CASE WHEN pe.phase_id IS NOT NULL THEN 'phase_semantic' ELSE 'plan_semantic' END AS matched_via, \
                    COALESCE(ph.updated_at, p.updated_at) AS item_updated_at \
               FROM plan_embeddings pe \
               JOIN catalog p ON p.id = pe.plan_id \
               LEFT JOIN plan_phases ph ON ph.id = pe.phase_id \
              WHERE pe.embedding_model = $2 \
                AND (pe.phase_id IS NULL OR ph.retired_at IS NULL) \
                AND (1.0 - (pe.embedding_vector <=> $1::vector)) >= $3 \
                AND ($6::TIMESTAMPTZ IS NULL OR COALESCE(ph.updated_at, p.updated_at) >= $6) \
                AND ($7::TIMESTAMPTZ IS NULL OR COALESCE(ph.updated_at, p.updated_at) <= $7) \
                AND ($5::UUID IS NULL OR ( \
                     CASE WHEN pe.phase_id IS NULL THEN \
                         (p.created_by_agent_session_uuid = $5 \
                          AND EXISTS (SELECT 1 FROM visible_sessions($10) vs WHERE vs.session_uuid = $5)) \
                         OR EXISTS ( \
                             SELECT 1 FROM plan_turn_provenance(p.id) s \
                               JOIN visible_sessions($10) vs ON vs.session_uuid = s.session_uuid \
                              WHERE s.session_uuid = $5 \
                         ) \
                     ELSE \
                         EXISTS ( \
                             SELECT 1 FROM plan_turn_provenance(p.id) s \
                               JOIN visible_sessions($10) vs ON vs.session_uuid = s.session_uuid \
                              WHERE s.session_uuid = $5 AND s.phase_id = pe.phase_id \
                         ) \
                     END \
                )) \
                AND (($8::TEXT IS NULL AND $9::TEXT IS NULL) OR EXISTS ( \
                     SELECT 1 FROM plan_turn_provenance(p.id) s \
                       JOIN visible_sessions($10) vs ON vs.session_uuid = s.session_uuid \
                       JOIN timeline_turns tt ON tt.session_uuid = s.session_uuid AND tt.turn_id = s.turn_id \
                       LEFT JOIN agent_session_metadata asm ON asm.session_uuid = vs.session_uuid \
                      WHERE ($5::UUID IS NULL OR s.session_uuid = $5) \
                        AND ($6::TIMESTAMPTZ IS NULL OR tt.end_timestamp >= $6) \
                        AND ($7::TIMESTAMPTZ IS NULL OR tt.start_timestamp <= $7) \
                        AND ($8 IS NULL OR vs.agent = $8) \
                        AND ($9 IS NULL OR asm.model = $9) \
                )) \
         ), best AS ( \
             SELECT DISTINCT ON (plan_id) * \
               FROM scored \
              ORDER BY plan_id, score DESC, (phase_id IS NOT NULL) DESC, phase_id \
         ) \
         SELECT plan_id, repo, title, summary, status, root_plan_id, phase_id, phase_title, \
                NULL::UUID AS agent_session_uuid, NULL::BIGINT AS turn_id, score, matched_via \
           FROM best \
          ORDER BY score DESC, item_updated_at DESC, plan_id \
          LIMIT $11",
    )
    .bind(vector_lit)
    .bind(query.embedding_model)
    .bind(query.semantic_min_score)
    .bind(query.repo)
    .bind(query.session)
    .bind(query.since)
    .bind(query.until)
    .bind(query.agent)
    .bind(query.model)
    .bind(tenant)
    .bind(limit)
    .fetch_all(pool)
    .await?)
}

async fn turn_plan_search(
    pool: &Pool,
    query: &PlanSearch<'_>,
    limit: i64,
    tenant: &str,
) -> Result<Vec<PlanCandidateRow>, RetrievalError> {
    let sessions: Vec<_> = query.matching_turns.iter().map(|t| t.0).collect();
    let turns: Vec<_> = query.matching_turns.iter().map(|t| t.1).collect();
    let scores: Vec<_> = query.matching_turns.iter().map(|t| t.2).collect();
    Ok(sqlx::query_as(
        "WITH catalog AS MATERIALIZED ( \
             SELECT * FROM visible_plans($7) p WHERE $4::TEXT IS NULL OR p.repo_name = $4 \
         ), hits AS MATERIALIZED ( \
             SELECT hit.session_uuid, hit.turn_id, hit.score \
               FROM unnest($1::UUID[], $2::BIGINT[], $3::REAL[]) hit(session_uuid, turn_id, score) \
               JOIN visible_sessions($7) vs ON vs.session_uuid = hit.session_uuid \
              WHERE $5::UUID IS NULL OR hit.session_uuid = $5 \
         ), matched AS ( \
             SELECT p.id AS plan_id, p.repo_name AS repo, p.title, p.summary, p.status, \
                    p.root_plan_id, \
                    CASE WHEN ph.retired_at IS NULL THEN s.phase_id ELSE NULL END AS phase_id, \
                    CASE WHEN ph.retired_at IS NULL THEN ph.title ELSE NULL END AS phase_title, \
                    s.session_uuid AS agent_session_uuid, s.turn_id, h.score, \
                    'transcript_turn'::TEXT AS matched_via, p.updated_at \
               FROM catalog p \
               CROSS JOIN LATERAL plan_turn_provenance(p.id) s \
               JOIN hits h ON h.session_uuid = s.session_uuid AND h.turn_id = s.turn_id \
               LEFT JOIN plan_phases ph ON ph.id = s.phase_id \
         ), best AS ( \
             SELECT DISTINCT ON (plan_id) * \
               FROM matched \
              ORDER BY plan_id, score DESC, phase_id NULLS LAST, agent_session_uuid, turn_id \
         ) \
         SELECT plan_id, repo, title, summary, status, root_plan_id, phase_id, phase_title, \
                agent_session_uuid, turn_id, score, matched_via \
           FROM best \
          ORDER BY score DESC, updated_at DESC, plan_id \
          LIMIT $6",
    )
    .bind(sessions)
    .bind(turns)
    .bind(scores)
    .bind(query.repo)
    .bind(query.session)
    .bind(limit)
    .bind(tenant)
    .fetch_all(pool)
    .await?)
}

fn fuse_plan_hits(
    lexical_hits: Vec<PlanCandidateRow>,
    semantic_hits: Vec<PlanCandidateRow>,
    turn_hits: Vec<PlanCandidateRow>,
) -> Vec<FusedPlan> {
    let mut by_plan: HashMap<Uuid, FusedPlan> = HashMap::new();

    for (idx, row) in lexical_hits.into_iter().enumerate() {
        let rank = idx + 1;
        let is_direct = row.matched_via != "transcript_turn";
        let hinted_turn = row.agent_session_uuid.zip(row.turn_id);
        by_plan.insert(
            row.plan_id,
            FusedPlan {
                row,
                rrf_score: rrf_contribution(rank),
                direct_rank: is_direct.then_some(rank),
                hinted_turn,
            },
        );
    }

    for (idx, row) in semantic_hits.into_iter().enumerate() {
        let rank = idx + 1;
        let contrib = rrf_contribution(rank);
        if let Some(existing) = by_plan.get_mut(&row.plan_id) {
            existing.rrf_score += contrib;
            let upgrade = existing.direct_rank.is_none()
                || (existing.row.phase_id.is_none() && row.phase_id.is_some());
            if upgrade {
                existing.row.phase_id = row.phase_id;
                existing.row.phase_title = row.phase_title;
                existing.row.matched_via = row.matched_via;
                existing.direct_rank = Some(rank);
            }
        } else {
            by_plan.insert(
                row.plan_id,
                FusedPlan {
                    row,
                    rrf_score: contrib,
                    direct_rank: Some(rank),
                    hinted_turn: None,
                },
            );
        }
    }

    for (idx, row) in turn_hits.into_iter().enumerate() {
        let rank = idx + 1;
        let contrib = rrf_contribution(rank);
        let hinted_turn = row.agent_session_uuid.zip(row.turn_id);
        if let Some(existing) = by_plan.get_mut(&row.plan_id) {
            existing.rrf_score += contrib;
            if existing.hinted_turn.is_none() {
                existing.hinted_turn = hinted_turn;
            }
        } else {
            by_plan.insert(
                row.plan_id,
                FusedPlan {
                    row,
                    rrf_score: contrib,
                    direct_rank: None,
                    hinted_turn,
                },
            );
        }
    }

    let mut fused: Vec<FusedPlan> = by_plan.into_values().collect();
    fused.sort_by(|left, right| {
        right
            .rrf_score
            .partial_cmp(&left.rrf_score)
            .unwrap_or(Ordering::Equal)
            .then_with(|| right.direct_rank.is_some().cmp(&left.direct_rank.is_some()))
            .then_with(|| left.row.plan_id.cmp(&right.row.plan_id))
    });
    fused
}

async fn recover_plan_turns(
    pool: &Pool,
    plans: &[FusedPlan],
    query: &PlanSearch<'_>,
    vector_lit: Option<&str>,
    tenant: &str,
) -> Result<HashMap<Uuid, Vec<RecoveredTurnRow>>, RetrievalError> {
    let plan_ids: Vec<Uuid> = plans.iter().map(|p| p.row.plan_id).collect();
    let phase_ids: Vec<Option<Uuid>> = plans.iter().map(|p| p.row.phase_id).collect();
    let rows: Vec<RecoveredTurnRow> = sqlx::query_as(
        "WITH targets AS ( \
             SELECT plan_id, matched_phase_id \
               FROM unnest($1::UUID[], $2::UUID[]) AS t(plan_id, matched_phase_id) \
         ), prov AS ( \
             SELECT t.plan_id, \
                    l.session_uuid, \
                    l.turn_id, \
                    COALESCE(bool_or(t.matched_phase_id IS NOT NULL AND l.phase_id = t.matched_phase_id), FALSE) AS matches_phase, \
                    COALESCE(bool_or(l.kind IN ('change', 'execution')), FALSE) AS has_direct_kind, \
                    COALESCE(bool_or(t.matched_phase_id IS NOT NULL AND l.phase_id = t.matched_phase_id AND l.kind IN ('change', 'execution')), FALSE) AS phase_has_direct_kind, \
                    array_agg(DISTINCT l.kind ORDER BY l.kind) AS kinds, \
                    COALESCE(array_agg(DISTINCT l.kind ORDER BY l.kind) FILTER (WHERE t.matched_phase_id IS NOT NULL AND l.phase_id = t.matched_phase_id), '{}'::TEXT[]) AS phase_kinds \
               FROM targets t \
               JOIN visible_plans($11) vp ON vp.id = t.plan_id \
               CROSS JOIN LATERAL plan_turn_provenance(vp.id) l \
               JOIN visible_sessions($11) cs ON cs.session_uuid = l.session_uuid \
              WHERE ($6::UUID IS NULL OR l.session_uuid = $6) \
              GROUP BY t.plan_id, l.session_uuid, l.turn_id \
         ), enriched AS ( \
             SELECT p.plan_id, p.session_uuid, p.turn_id, p.matches_phase, \
                    p.has_direct_kind, p.phase_has_direct_kind, p.kinds, p.phase_kinds, \
                    tt.start_timestamp, tt.user_prompt_text, \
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
                    ) AS assistant_text, \
                    CASE WHEN $4::TEXT IS NOT NULL THEN \
                        (SELECT MAX(1.0 - (re.embedding_vector <=> ($4::TEXT)::vector))::REAL \
                           FROM retrieval_embeddings re \
                          WHERE re.session_uuid = tt.session_uuid \
                            AND re.turn_id = tt.turn_id \
                            AND re.embedding_model = $5 \
                            AND re.source_kind IN ('user_prompt', 'assistant_text', 'turn_digest') \
                            AND re.embedding_vector IS NOT NULL) \
                    END AS sem_score \
               FROM prov p \
               JOIN visible_sessions($11) cs ON cs.session_uuid = p.session_uuid \
               JOIN timeline_turns tt \
                 ON tt.session_uuid = p.session_uuid AND tt.turn_id = p.turn_id \
               LEFT JOIN agent_session_metadata asm ON asm.session_uuid = cs.session_uuid \
              WHERE ($7::TEXT IS NULL OR cs.agent = $7) \
                AND ($8::TEXT IS NULL OR asm.model = $8) \
                AND ($9::TIMESTAMPTZ IS NULL OR tt.end_timestamp >= $9) \
                AND ($10::TIMESTAMPTZ IS NULL OR tt.start_timestamp <= $10) \
         ) \
         SELECT plan_id, session_uuid, turn_id, matches_phase, has_direct_kind, \
                phase_has_direct_kind, kinds, phase_kinds, start_timestamp, \
                user_prompt_text, assistant_text, sem_score, \
                (COALESCE( \
                    ts_rank_cd( \
                        to_tsvector('simple', left(concat_ws(' ', user_prompt_text, assistant_text), 65536)), \
                        plainto_tsquery('simple', $3), \
                        32 \
                    ), \
                    0.0 \
                ) \
                + CASE WHEN COALESCE(user_prompt_text, '') ILIKE '%' || $3 || '%' THEN 0.5 ELSE 0.0 END \
                + CASE WHEN COALESCE(assistant_text, '') ILIKE '%' || $3 || '%' THEN 0.3 ELSE 0.0 END)::REAL AS lex_score \
           FROM enriched",
    )
    .bind(plan_ids)
    .bind(phase_ids)
    .bind(query.text)
    .bind(vector_lit)
    .bind(query.embedding_model)
    .bind(query.session)
    .bind(query.agent)
    .bind(query.model)
    .bind(query.since)
    .bind(query.until)
    .bind(tenant)
    .fetch_all(pool)
    .await?;

    let mut grouped: HashMap<Uuid, Vec<RecoveredTurnRow>> = HashMap::new();
    for row in rows {
        grouped.entry(row.plan_id).or_default().push(row);
    }
    Ok(grouped)
}

fn pick_best_turn(
    mut turns: Vec<RecoveredTurnRow>,
    has_matched_phase: bool,
    hinted_turn: Option<(Uuid, i64)>,
) -> Option<RecoveredTurnRow> {
    if turns.is_empty() {
        return None;
    }
    turns.sort_by(|left, right| compare_turn(right, left, has_matched_phase, hinted_turn));
    turns.into_iter().next()
}

fn compare_turn(
    left: &RecoveredTurnRow,
    right: &RecoveredTurnRow,
    has_matched_phase: bool,
    hinted_turn: Option<(Uuid, i64)>,
) -> Ordering {
    let phase_cmp = if has_matched_phase {
        left.matches_phase.cmp(&right.matches_phase)
    } else {
        Ordering::Equal
    };
    let left_query = left.lex_score > 0.0 || hinted_turn == Some((left.session_uuid, left.turn_id));
    let right_query =
        right.lex_score > 0.0 || hinted_turn == Some((right.session_uuid, right.turn_id));
    let left_direct = if left.matches_phase {
        left.phase_has_direct_kind
    } else {
        left.has_direct_kind
    };
    let right_direct = if right.matches_phase {
        right.phase_has_direct_kind
    } else {
        right.has_direct_kind
    };
    let left_rel = left.lex_score + left.sem_score.unwrap_or(0.0).max(0.0);
    let right_rel = right.lex_score + right.sem_score.unwrap_or(0.0).max(0.0);

    phase_cmp
        .then_with(|| left_query.cmp(&right_query))
        .then_with(|| {
            if !left_query && !right_query {
                left_direct.cmp(&right_direct)
            } else {
                Ordering::Equal
            }
        })
        .then_with(|| left_rel.partial_cmp(&right_rel).unwrap_or(Ordering::Equal))
        .then_with(|| left_direct.cmp(&right_direct))
        .then_with(|| left.start_timestamp.cmp(&right.start_timestamp))
        .then_with(|| left.turn_id.cmp(&right.turn_id))
}

#[derive(Debug, Deserialize)]
pub(super) struct PlanQuery {
    plan_id: Uuid,
    phase_id: Option<Uuid>,
    history: Option<bool>,
}

#[derive(Debug, Serialize, sqlx::FromRow)]
struct PlanTurn {
    phase_id: Option<Uuid>,
    agent_session_uuid: Uuid,
    turn_id: i64,
    timestamp: DateTime<Utc>,
    preview: String,
    kinds: Vec<String>,
    event_ids: Vec<i64>,
}

#[derive(Debug, Serialize)]
pub(super) struct PlanRecord {
    plan: PlanView,
    phase_id: Option<Uuid>,
    turns: Vec<PlanTurn>,
    #[serde(skip_serializing_if = "Option::is_none")]
    history: Option<Vec<PlanEventView>>,
}

pub(super) async fn plan_route(
    State(state): State<Arc<RetrievalState>>,
    Query(query): Query<PlanQuery>,
) -> Result<Json<PlanRecord>, RetrievalError> {
    let mut tx = plans::read_snapshot(&state.pool).await?;
    let mut plan = plans::read_plan(&mut tx, query.plan_id)
        .await?
        .ok_or_else(|| not_found(format!("plan not found: {}", query.plan_id)))?;
    if let Some(phase_id) = query.phase_id {
        plan.phases.retain(|phase| phase.id == phase_id);
        if plan.phases.is_empty() {
            return Err(not_found(format!(
                "phase {phase_id} not found in plan {}",
                plan.id
            )));
        }
        plan.branches
            .retain(|branch| branch.anchor_phase_ids.contains(&phase_id));
        if let Some(authoring) = plan.authoring.as_mut() {
            authoring.document.phases.retain(|id, _| *id == phase_id);
            authoring.needs_review.retain(|id, _| *id == phase_id);
        }
    }
    let turns = plan_turns(&mut tx, query.plan_id, query.phase_id).await?;
    let history = if query.history.unwrap_or(false) {
        let mut events = plans::read_events(&mut *tx, query.plan_id).await?;
        if let Some(phase_id) = query.phase_id {
            let phase_key = phase_id.to_string();
            events
                .retain(|event| event.phase_id == Some(phase_id) || edits_phase(event, &phase_key));
        }
        Some(events)
    } else {
        None
    };
    tx.commit().await?;
    Ok(Json(PlanRecord {
        plan,
        phase_id: query.phase_id,
        turns,
        history,
    }))
}

async fn plan_turns(
    connection: &mut sqlx::PgConnection,
    plan_id: Uuid,
    phase_id: Option<Uuid>,
) -> Result<Vec<PlanTurn>, RetrievalError> {
    Ok(sqlx::query_as(
        "SELECT l.phase_id, t.session_uuid AS agent_session_uuid, t.turn_id, \
                t.start_timestamp AS timestamp, t.preview, \
                array_agg(DISTINCT l.kind ORDER BY l.kind) AS kinds, \
                COALESCE(array_agg(DISTINCT l.event_id ORDER BY l.event_id) \
                    FILTER (WHERE l.event_id IS NOT NULL), '{}') AS event_ids \
           FROM plan_turn_provenance($1) l JOIN timeline_turns t USING (session_uuid, turn_id) \
          WHERE EXISTS(SELECT FROM visible_sessions($3) vs WHERE vs.session_uuid=l.session_uuid) AND ($2::UUID IS NULL OR l.phase_id = $2) \
          GROUP BY l.phase_id, t.session_uuid, t.turn_id \
          ORDER BY t.start_timestamp, t.session_uuid, t.turn_id, l.phase_id NULLS FIRST",
    )
    .bind(plan_id)
    .bind(phase_id).bind(crate::tenant::current())
    .fetch_all(connection)
    .await?)
}

fn edits_phase(event: &PlanEventView, phase_id: &str) -> bool {
    event
        .authoring_change
        .as_ref()
        .and_then(|change| change["changes"].as_array())
        .is_some_and(|operations| {
            operations.iter().any(|op| {
                op["id"].as_str() == Some(phase_id)
                    && matches!(
                        op["op"].as_str(),
                        Some(
                            "edit_phase"
                                | "add_phase"
                                | "move_phase"
                                | "retire_phase"
                                | "record_evidence"
                        )
                    )
            })
        })
}

fn not_found(message: String) -> RetrievalError {
    RetrievalError {
        status: StatusCode::NOT_FOUND,
        message,
    }
}
