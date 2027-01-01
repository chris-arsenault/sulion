use super::*;

pub(in crate::retrieval) const RRF_K: f32 = 60.0;

pub(in crate::retrieval) fn candidate_limit(display_limit: i64) -> i64 {
    (display_limit * 4).clamp(40, 200)
}

pub(in crate::retrieval) fn rrf_contribution(rank: usize) -> f32 {
    1.0 / (RRF_K + rank as f32)
}

/// True when `text` contains the trimmed query verbatim (case-insensitive) or
/// contains every code-like identifier/path token from the query verbatim.
pub(super) fn is_exact_literal_match(query: &str, text: &str) -> bool {
    let q = query.trim();
    if q.len() < 3 || text.is_empty() {
        return false;
    }
    let q_lower = q.to_lowercase();
    let t_lower = text.to_lowercase();
    if t_lower.contains(&q_lower) {
        return true;
    }
    let identifiers: Vec<&str> = q
        .split_whitespace()
        .map(|tok| {
            tok.trim_matches(|c: char| matches!(c, '"' | '\'' | '`' | ',' | ';' | '(' | ')'))
        })
        .filter(|tok| is_identifier_or_path_token(tok))
        .collect();
    !identifiers.is_empty()
        && identifiers
            .iter()
            .all(|tok| t_lower.contains(&tok.to_lowercase()))
}

fn is_identifier_or_path_token(token: &str) -> bool {
    if token.len() < 4 {
        return false;
    }
    if token.contains('_') || token.contains('/') || token.contains("::") {
        return true;
    }
    let has_dot_inside =
        token.trim_matches('.').contains('.') && token.chars().any(|c| c.is_ascii_alphanumeric());
    if has_dot_inside {
        return true;
    }
    let has_upper = token.chars().any(|c| c.is_ascii_uppercase());
    let has_lower = token.chars().any(|c| c.is_ascii_lowercase());
    let has_digit = token.chars().any(|c| c.is_ascii_digit());
    (has_upper && has_digit)
        || (has_upper && has_lower && token.chars().skip(1).any(|c| c.is_ascii_uppercase()))
}

/// Fuse lexical and semantic transcript candidate lists via Reciprocal Rank
/// Fusion (`RRF_K = 60.0`) plus an optional exact-identifier/literal lane.
/// Every contributing lane adds a strictly positive term, so adding a weak
/// second signal never lowers a strong single-channel hit.
pub(super) fn fuse_transcript_results(
    lexical: Vec<SearchResult>,
    semantic: Vec<SearchResult>,
    apply_exact_lane: bool,
) -> Vec<SearchResult> {
    let lexical = dedup_and_sort(lexical, |r| r.lexical_score.unwrap_or(0.0));
    let semantic = dedup_and_sort(semantic, |r| r.semantic_score.unwrap_or(0.0));

    let mut merged: HashMap<ResultKey, SearchResult> = HashMap::new();

    for (idx, mut item) in lexical.into_iter().enumerate() {
        item.score = rrf_contribution(idx + 1);
        merged.insert(ResultKey::from_result(&item), item);
    }

    for (idx, mut item) in semantic.into_iter().enumerate() {
        let contrib = rrf_contribution(idx + 1);
        let key = ResultKey::from_result(&item);
        if let Some(existing) = merged.get_mut(&key) {
            existing.semantic_score = item.semantic_score;
            existing.exact_match = existing.exact_match || item.exact_match;
            existing.score += contrib;
        } else {
            item.score = contrib;
            merged.insert(key, item);
        }
    }

    if apply_exact_lane {
        let mut exact_keys: Vec<ResultKey> = merged
            .iter()
            .filter(|(_, result)| result.exact_match)
            .map(|(key, _)| key.clone())
            .collect();
        exact_keys.sort_by(|left_key, right_key| {
            let left = &merged[left_key];
            let right = &merged[right_key];
            right
                .lexical_score
                .unwrap_or(0.0)
                .partial_cmp(&left.lexical_score.unwrap_or(0.0))
                .unwrap_or(Ordering::Equal)
                .then_with(|| {
                    right
                        .semantic_score
                        .unwrap_or(0.0)
                        .partial_cmp(&left.semantic_score.unwrap_or(0.0))
                        .unwrap_or(Ordering::Equal)
                })
                .then_with(|| right.timestamp.cmp(&left.timestamp))
        });
        for (idx, key) in exact_keys.into_iter().enumerate() {
            if let Some(result) = merged.get_mut(&key) {
                result.score += rrf_contribution(idx + 1);
            }
        }
    }

    merged.into_values().collect()
}

fn dedup_and_sort(
    items: Vec<SearchResult>,
    score_of: impl Fn(&SearchResult) -> f32,
) -> Vec<SearchResult> {
    let mut best: HashMap<ResultKey, SearchResult> = HashMap::new();
    for item in items {
        let key = ResultKey::from_result(&item);
        match best.get(&key) {
            Some(existing) if score_of(existing) >= score_of(&item) => {}
            _ => {
                best.insert(key, item);
            }
        }
    }
    let mut list: Vec<SearchResult> = best.into_values().collect();
    list.sort_by(|left, right| {
        score_of(right)
            .partial_cmp(&score_of(left))
            .unwrap_or(Ordering::Equal)
            .then_with(|| right.timestamp.cmp(&left.timestamp))
    });
    list
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stub_result(
        turn_id: i64,
        lexical: Option<f32>,
        semantic: Option<f32>,
        exact_match: bool,
    ) -> SearchResult {
        SearchResult {
            source_kind: "assistant_text".to_string(),
            score: 0.0,
            lexical_score: lexical,
            semantic_score: semantic,
            repo: Some("sulion".to_string()),
            agent_session_uuid: Uuid::nil(),
            agent: "claude-code".to_string(),
            pty_session_id: None,
            turn_id: Some(turn_id),
            operation_ord: None,
            byte_offset: Some(turn_id * 10),
            block_ord: Some(0),
            timestamp: None,
            preview: String::new(),
            snippet: String::new(),
            tool: None,
            evidence: None,
            archived: false,
            episode_turns: Vec::new(),
            related_links: Vec::new(),
            exact_match,
        }
    }

    #[test]
    fn adding_weak_semantic_hit_never_lowers_lexical_hit() {
        let lex_only =
            fuse_transcript_results(vec![stub_result(1, Some(0.95), None, true)], vec![], true);
        let with_weak_sem = fuse_transcript_results(
            vec![stub_result(1, Some(0.95), None, true)],
            vec![
                stub_result(2, None, Some(0.48), false),
                stub_result(1, None, Some(0.25), true),
            ],
            true,
        );
        let hit_a_only = lex_only.iter().find(|r| r.turn_id == Some(1)).unwrap();
        let hit_a_both = with_weak_sem.iter().find(|r| r.turn_id == Some(1)).unwrap();
        let hit_b_sem = with_weak_sem.iter().find(|r| r.turn_id == Some(2)).unwrap();

        assert!(hit_a_both.score > hit_a_only.score);
        assert!(hit_a_both.score > hit_b_sem.score);
        assert_eq!(hit_a_both.lexical_score, Some(0.95));
        assert_eq!(hit_a_both.semantic_score, Some(0.25));
    }

    #[test]
    fn exact_literal_matches_identifiers_paths_and_phrases() {
        assert!(is_exact_literal_match(
            "SULION_EMBED_RETRY_BUDGET_V2",
            "Wired SULION_EMBED_RETRY_BUDGET_V2 into config"
        ));
        assert!(is_exact_literal_match(
            "where is plan_turn_provenance defined",
            "CREATE FUNCTION plan_turn_provenance(target_plan UUID)"
        ));
        assert!(is_exact_literal_match(
            "backend/src/retrieval/search.rs",
            "Edited backend/src/retrieval/search.rs for RRF"
        ));
        assert!(!is_exact_literal_match(
            "deduplicate concurrent credential refresh calls",
            "Prevented the thundering herd during OAuth token refresh with singleflight"
        ));
    }

    #[test]
    fn exact_literal_handles_leading_multibyte_utf8_without_panicking() {
        assert!(is_exact_literal_match("€FooBar", "price token €FooBar ok"));
        assert!(is_exact_literal_match(
            "check —MyType usage",
            "uses —MyType here"
        ));
        assert!(!is_exact_literal_match("日本語CamelCase", "unrelated text"));
    }
}
