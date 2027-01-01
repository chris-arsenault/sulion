use super::*;
use crate::retrieval::embeddings::is_low_value_shell_command;

const NON_SHELL_LOW_VALUE_TOOL_NAMES: &[&str] = &[
    "write_stdin",
    "apply_patch",
    "edit",
    "write",
    "read",
    "glob",
    "grep",
    "view_image",
];

const SHELL_TOOL_NAMES: &[&str] = &["bash", "exec_command", "run_command", "exec"];

const DEFAULT_QUERY_EVIDENCE_OPS: usize = 4;
const MAX_EXCERPT_CHARS: usize = 220;
const MAX_SUMMARY_CHARS: usize = 160;

pub(super) fn non_shell_low_value_tool_names() -> Vec<String> {
    NON_SHELL_LOW_VALUE_TOOL_NAMES
        .iter()
        .map(|name| (*name).to_string())
        .collect()
}

pub(super) fn is_low_value_operation(
    name: Option<&str>,
    raw_name: Option<&str>,
    operation_type: Option<&str>,
    input: Option<&Value>,
) -> bool {
    is_low_value_operation_cmd(name, raw_name, operation_type, command_from_input(input))
}

pub(super) fn is_low_value_operation_cmd(
    name: Option<&str>,
    raw_name: Option<&str>,
    operation_type: Option<&str>,
    cmd: Option<&str>,
) -> bool {
    let matches_any = |list: &[&str]| {
        [name, raw_name, operation_type]
            .into_iter()
            .flatten()
            .any(|candidate| {
                let lower = candidate.to_ascii_lowercase();
                list.iter().any(|entry| *entry == lower)
            })
    };
    if matches_any(NON_SHELL_LOW_VALUE_TOOL_NAMES) {
        return true;
    }
    if matches_any(SHELL_TOOL_NAMES) {
        return cmd.is_none_or(is_low_value_shell_command);
    }
    false
}

fn command_from_input(input: Option<&Value>) -> Option<&str> {
    let Value::Object(map) = input? else {
        return None;
    };
    map.get("cmd")
        .and_then(Value::as_str)
        .or_else(|| map.get("command").and_then(Value::as_str))
}

/// Detects silent nonzero shell exit codes at the start of trimmed lines in
/// tool result text (e.g. `Command exited with code 1`, `Process exited with
/// code 2`, `Exit code 127`). Respects explicit exit `0` envelope headers
/// before `Output:` (Codex format) and clears earlier nonzero codes when a
/// later line-anchored exit `0` appears.
pub(crate) fn detect_nonzero_exit_code(result_content: Option<&str>) -> Option<i32> {
    let text = result_content?;
    if text.is_empty() {
        return None;
    }
    let lower = text.to_ascii_lowercase();

    // Respect Codex-style envelope headers (`Process exited with code N`
    // preceding `Output:`) so raw stdout/stderr lines inside `Output:` cannot
    // contradict an authoritative exit code 0 (or nonzero).
    let mut header_code: Option<i32> = None;
    for line in lower.lines().take(8) {
        let trimmed = line.trim();
        if trimmed == "output:" {
            if let Some(code) = header_code {
                return (code != 0).then_some(code);
            }
            break;
        }
        if let Some(code) = parse_line_exit_code(trimmed) {
            header_code = Some(code);
        }
    }

    let mut found = None;
    for line in lower.lines() {
        if let Some(code) = parse_line_exit_code(line.trim()) {
            found = (code != 0).then_some(code);
        }
    }
    found
}

fn parse_line_exit_code(trimmed_lower: &str) -> Option<i32> {
    const PATTERNS: &[&str] = &[
        "command exited with code ",
        "process exited with code ",
        "command exited with status ",
        "process exited with status ",
        "exited with code ",
        "exited with status ",
        "exit code:",
        "exit code ",
        "exit status:",
        "exit status ",
    ];
    for pattern in PATTERNS {
        if let Some(after) = trimmed_lower.strip_prefix(pattern) {
            if let Some(code) = parse_leading_exit_code(after) {
                return Some(code);
            }
        }
    }
    None
}

fn parse_leading_exit_code(rest: &str) -> Option<i32> {
    let trimmed = rest.trim_start();
    let mut chars = trimmed.char_indices().peekable();
    let mut end = 0usize;
    if let Some(&(idx, '-')) = chars.peek() {
        end = idx + 1;
        chars.next();
    }
    let digits_start = end;
    while let Some(&(idx, ch)) = chars.peek() {
        if ch.is_ascii_digit() {
            end = idx + ch.len_utf8();
            chars.next();
        } else {
            break;
        }
    }
    if end == digits_start {
        return None;
    }
    if let Some(&(_, next_ch)) = chars.peek() {
        if next_ch.is_ascii_alphanumeric() || next_ch == '_' {
            return None;
        }
    }
    trimmed[..end].parse::<i32>().ok()
}

struct CandidateOp {
    operation_ord: i32,
    name: String,
    operation_category: Option<String>,
    operation_type: Option<String>,
    is_error: bool,
    exit_code: Option<i32>,
    input: Option<Value>,
    summary: Option<String>,
    result_content: Option<String>,
    result_payload_text: Option<String>,
}

struct QuerySignals {
    phrase: Option<String>,
    terms: Vec<String>,
    paths: Vec<String>,
    numbers: Vec<String>,
    wants_error: bool,
}

impl QuerySignals {
    fn from_query(q: &str) -> Self {
        let normalized = q
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_ascii_lowercase();
        let phrase = (normalized.len() >= 4 && normalized.contains(' ')).then_some(normalized);
        let mut terms = Vec::new();
        let mut paths = Vec::new();
        let mut numbers = Vec::new();
        let mut wants_error = false;
        for raw in q.split(|ch: char| {
            ch.is_whitespace() || matches!(ch, ',' | ';' | '(' | ')' | '[' | ']' | '"' | '\'')
        }) {
            let tok = raw.trim_matches(|ch: char| matches!(ch, '.' | ':' | '?' | '!' | '`'));
            if tok.is_empty() {
                continue;
            }
            let lower = tok.to_ascii_lowercase();
            if matches!(
                lower.as_str(),
                "error"
                    | "errors"
                    | "fail"
                    | "failed"
                    | "failure"
                    | "panic"
                    | "exception"
                    | "exit"
                    | "nonzero"
                    | "broken"
                    | "crash"
            ) {
                wants_error = true;
            }
            if is_path_query_token(&lower) {
                if !paths.contains(&lower) {
                    paths.push(lower);
                }
            } else if lower.chars().any(|ch| ch.is_ascii_digit()) {
                if !numbers.contains(&lower) {
                    numbers.push(lower);
                }
            } else if lower.len() >= 3 && !is_stopword(&lower) && !terms.contains(&lower) {
                terms.push(lower);
            }
        }
        Self {
            phrase,
            terms,
            paths,
            numbers,
            wants_error,
        }
    }
}

fn is_path_query_token(tok: &str) -> bool {
    if tok.contains('/') && tok.len() >= 3 {
        return true;
    }
    if let Some((stem, ext)) = tok.rsplit_once('.') {
        return !stem.is_empty()
            && stem.chars().any(|ch| ch.is_ascii_alphabetic())
            && (1..=5).contains(&ext.len())
            && ext.chars().all(|ch| ch.is_ascii_alphabetic());
    }
    false
}

const STOPWORDS: &[&str] = &[
    "the", "and", "for", "with", "was", "were", "that", "this", "from", "what", "how", "did",
    "are", "our", "not", "but", "you", "can", "all", "has", "have", "into", "about", "when",
    "where", "why", "who", "didnt", "does", "then", "than",
];

fn is_stopword(tok: &str) -> bool {
    STOPWORDS.contains(&tok)
}

fn contains_token_bounded(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let bytes = haystack.as_bytes();
    let mut start = 0;
    while let Some(pos) = haystack[start..].find(needle) {
        let abs = start + pos;
        let end = abs + needle.len();
        let left_ok = abs == 0 || !bytes[abs - 1].is_ascii_alphanumeric();
        let right_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
        if left_ok && right_ok {
            return true;
        }
        start = abs + needle.len();
    }
    false
}

fn score_operation(
    op: &CandidateOp,
    signals: &QuerySignals,
    matched_operation_ord: Option<i32>,
) -> i32 {
    let mut score = 0i32;
    if matched_operation_ord == Some(op.operation_ord) {
        score += 10_000;
    }
    let input_text = op
        .input
        .as_ref()
        .map(Value::to_string)
        .unwrap_or_default()
        .to_ascii_lowercase();
    let result_text = op
        .result_content
        .as_deref()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let payload_text = op
        .result_payload_text
        .as_deref()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let name_lower = op.name.to_ascii_lowercase();

    let in_any = |needle: &str, bounded: bool| -> (bool, bool) {
        let check = |hay: &str| {
            if bounded {
                contains_token_bounded(hay, needle)
            } else {
                hay.contains(needle)
            }
        };
        let in_result = check(&result_text) || check(&payload_text);
        let in_input = check(&input_text) || check(&name_lower);
        (in_input || in_result, in_result)
    };

    if let Some(phrase) = &signals.phrase {
        let (matched, in_result) = in_any(phrase, false);
        if matched {
            score += 60 + if in_result { 10 } else { 0 };
        }
    }
    for path in &signals.paths {
        let (matched, in_result) = in_any(path, false);
        if matched {
            score += 40 + if in_result { 5 } else { 0 };
        }
    }
    for num in &signals.numbers {
        let (matched, in_result) = in_any(num, true);
        if matched {
            score += 35 + if in_result { 10 } else { 0 };
        }
    }
    for term in &signals.terms {
        let (matched, in_result) = in_any(term, false);
        if matched {
            score += 20 + if in_result { 5 } else { 0 };
        }
    }

    if op.is_error {
        score += 25;
        if signals.wants_error {
            score += 30;
        }
    }
    if matches!(op.name.as_str(), "agent" | "task")
        || op.operation_category.as_deref() == Some("delegate")
    {
        score += 15;
    }
    if command_from_input(op.input.as_ref()).is_some_and(|cmd| !is_low_value_shell_command(cmd)) {
        score += 10;
    }
    score
}

fn extract_focused_excerpt(op: &CandidateOp, signals: &QuerySignals) -> Option<String> {
    let source = op
        .result_content
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            op.result_payload_text
                .as_deref()
                .filter(|s| !s.trim().is_empty())
        })?;

    let lines: Vec<&str> = source.lines().collect();
    let mut best_line: Option<(usize, i32)> = None;
    for (idx, line) in lines.iter().enumerate() {
        let lower = line.to_ascii_lowercase();
        let mut line_score = 0i32;
        if let Some(phrase) = &signals.phrase {
            if lower.contains(phrase) {
                line_score += 50;
            }
        }
        for path in &signals.paths {
            if lower.contains(path) {
                line_score += 30;
            }
        }
        for num in &signals.numbers {
            if contains_token_bounded(&lower, num) {
                line_score += 25;
            }
        }
        for term in &signals.terms {
            if lower.contains(term) {
                line_score += 15;
            }
        }
        if op.is_error
            && (lower.contains("error")
                || lower.contains("failed")
                || lower.contains("exited with code")
                || lower.contains("exit code"))
        {
            line_score += 10;
        }
        if line_score > 0 && best_line.is_none_or(|(_, best)| line_score > best) {
            best_line = Some((idx, line_score));
        }
    }

    let anchor_idx = match best_line {
        Some((idx, _)) => idx,
        None if op.is_error => lines
            .iter()
            .position(|line| !line.trim().is_empty())
            .unwrap_or(0),
        None => return None,
    };

    let end_idx = (anchor_idx + 2).min(lines.len());
    let joined = lines[anchor_idx..end_idx]
        .iter()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" | ");
    if joined.is_empty() {
        return None;
    }
    Some(truncate_excerpt(&joined, MAX_EXCERPT_CHARS))
}

fn truncate_excerpt(text: &str, max_chars: usize) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= max_chars {
        return collapsed;
    }
    let mut out: String = collapsed
        .chars()
        .take(max_chars.saturating_sub(3))
        .collect();
    out.push_str("...");
    out
}

fn operation_summary(input: Option<&Value>) -> Option<String> {
    let Value::Object(map) = input? else {
        return None;
    };
    let raw = map
        .get("cmd")
        .and_then(Value::as_str)
        .or_else(|| map.get("command").and_then(Value::as_str))
        .or_else(|| map.get("file_path").and_then(Value::as_str))
        .or_else(|| map.get("path").and_then(Value::as_str))
        .or_else(|| {
            map.get("file_edits")
                .and_then(Value::as_array)
                .and_then(|edits| edits.first())
                .and_then(|entry| entry.get("path"))
                .and_then(Value::as_str)
        })
        .or_else(|| map.get("pattern").and_then(Value::as_str))
        .or_else(|| map.get("query").and_then(Value::as_str))
        .or_else(|| map.get("description").and_then(Value::as_str))?;
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return None;
    }
    Some(truncate_excerpt(&collapsed, MAX_SUMMARY_CHARS))
}

pub(in crate::retrieval) async fn load_evidence(
    pool: &Pool,
    session_uuid: Uuid,
    turn_id: i64,
    include_low_value: bool,
    operation_limit: Option<i64>,
    query: Option<&str>,
    matched_operation_ord: Option<i32>,
) -> Result<Option<EvidencePacket>, RetrievalError> {
    let turn = sqlx::query(
        "SELECT tt.preview, tt.start_timestamp, tt.end_timestamp, tt.operation_count, \
                (cs.purged_at IS NOT NULL) AS archived \
           FROM timeline_turns tt \
           JOIN visible_sessions($3) cs ON cs.session_uuid = tt.session_uuid \
          WHERE tt.session_uuid = $1 AND tt.turn_id = $2",
    )
    .bind(session_uuid)
    .bind(turn_id)
    .bind(crate::tenant::current())
    .fetch_optional(pool)
    .await?;
    let Some(turn) = turn else {
        return Ok(None);
    };
    let archived: bool = turn.try_get("archived").unwrap_or(false);
    let turn_op_count: i32 = turn.try_get("operation_count").unwrap_or(0);

    let db_total_ops: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::BIGINT FROM timeline_operations WHERE session_uuid = $1 AND turn_id = $2",
    )
    .bind(session_uuid)
    .bind(turn_id)
    .fetch_one(pool)
    .await?;
    let total_operations = if archived && db_total_ops == 0 {
        Some(turn_op_count as i64)
    } else {
        Some(db_total_ops)
    };

    let candidates = load_candidate_operations(
        pool,
        session_uuid,
        turn_id,
        include_low_value,
        operation_limit,
        query.is_some(),
        matched_operation_ord,
    )
    .await?;
    let operations =
        select_evidence_operations(candidates, operation_limit, query, matched_operation_ord);
    let file_touches = load_evidence_file_touches(pool, session_uuid, turn_id, archived).await?;

    Ok(Some(EvidencePacket {
        archived,
        turn_preview: turn.try_get("preview").ok(),
        turn_start_timestamp: turn.try_get("start_timestamp").ok(),
        turn_end_timestamp: turn.try_get("end_timestamp").ok(),
        operations,
        total_operations,
        file_touches,
    }))
}

async fn load_candidate_operations(
    pool: &Pool,
    session_uuid: Uuid,
    turn_id: i64,
    include_low_value: bool,
    operation_limit: Option<i64>,
    has_query: bool,
    matched_operation_ord: Option<i32>,
) -> Result<Vec<CandidateOp>, RetrievalError> {
    let non_shell_low_value = non_shell_low_value_tool_names();
    let meta_rows = sqlx::query(
        "SELECT operation_ord, name, raw_name, operation_type, \
                COALESCE(input->>'cmd', input->>'command') AS cmd \
           FROM timeline_operations \
          WHERE session_uuid = $1 AND turn_id = $2 \
            AND ($3::BOOLEAN OR operation_ord = $5 OR NOT ( \
                 lower(COALESCE(name, '')) = ANY($4::TEXT[]) \
                 OR lower(COALESCE(raw_name, '')) = ANY($4::TEXT[]) \
                 OR lower(COALESCE(operation_type, '')) = ANY($4::TEXT[]) \
            )) \
          ORDER BY operation_ord ASC",
    )
    .bind(session_uuid)
    .bind(turn_id)
    .bind(include_low_value)
    .bind(&non_shell_low_value)
    .bind(matched_operation_ord)
    .fetch_all(pool)
    .await?;

    let mut surviving_ords: Vec<i32> = meta_rows
        .into_iter()
        .filter_map(|row| {
            let operation_ord: i32 = row.get("operation_ord");
            if include_low_value || matched_operation_ord == Some(operation_ord) {
                return Some(operation_ord);
            }
            let name: String = row.try_get("name").unwrap_or_default();
            let raw_name: Option<String> = row.try_get("raw_name").ok().flatten();
            let operation_type: Option<String> = row.try_get("operation_type").ok().flatten();
            let cmd: Option<String> = row.try_get("cmd").ok().flatten();
            (!is_low_value_operation_cmd(
                Some(&name),
                raw_name.as_deref(),
                operation_type.as_deref(),
                cmd.as_deref(),
            ))
            .then_some(operation_ord)
        })
        .collect();

    let hydrate_cap: Option<usize> = if has_query {
        Some(256)
    } else {
        operation_limit.map(|lim| lim.max(0) as usize)
    };
    if let Some(cap) = hydrate_cap {
        if surviving_ords.len() > cap {
            let keep_matched = matched_operation_ord
                .filter(|ord| surviving_ords.contains(ord) && !surviving_ords[..cap].contains(ord));
            surviving_ords.truncate(cap);
            if let Some(ord) = keep_matched {
                if !surviving_ords.is_empty() {
                    let last = surviving_ords.len() - 1;
                    surviving_ords[last] = ord;
                } else {
                    surviving_ords.push(ord);
                }
            }
        }
    }
    if surviving_ords.is_empty() {
        return Ok(Vec::new());
    }

    let operation_rows = sqlx::query(
        "SELECT operation_ord, name, operation_category, operation_type, \
                is_error, result_is_error, input, \
                CASE \
                  WHEN result_content IS NULL THEN NULL \
                  WHEN length(result_content) <= 40960 THEN result_content \
                  ELSE left(result_content, 32768) || E'\n...\n' || right(result_content, 8192) \
                END AS result_content, \
                CASE \
                  WHEN result_payload IS NULL THEN NULL \
                  ELSE left(result_payload::TEXT, 16384) \
                END AS result_payload_text \
           FROM timeline_operations \
          WHERE session_uuid = $1 AND turn_id = $2 AND operation_ord = ANY($3::INT[]) \
          ORDER BY operation_ord ASC",
    )
    .bind(session_uuid)
    .bind(turn_id)
    .bind(&surviving_ords)
    .fetch_all(pool)
    .await?;

    Ok(operation_rows
        .into_iter()
        .map(|row| {
            let operation_ord: i32 = row.get("operation_ord");
            let name: String = row.try_get("name").unwrap_or_default();
            let operation_type: Option<String> = row.try_get("operation_type").ok().flatten();
            let input: Option<Value> = row.try_get("input").ok().flatten();
            let result_content: Option<String> = row.try_get("result_content").ok().flatten();
            let exit_code = detect_nonzero_exit_code(result_content.as_deref());
            let is_error = row.try_get::<bool, _>("is_error").unwrap_or(false)
                || row.try_get::<bool, _>("result_is_error").unwrap_or(false)
                || exit_code.is_some();
            let summary = operation_summary(input.as_ref());
            CandidateOp {
                operation_ord,
                name,
                operation_category: row.try_get("operation_category").ok().flatten(),
                operation_type,
                is_error,
                exit_code,
                input,
                summary,
                result_content,
                result_payload_text: row.try_get("result_payload_text").ok().flatten(),
            }
        })
        .collect())
}

impl CandidateOp {
    fn into_evidence(self, excerpt: Option<String>) -> EvidenceOperation {
        EvidenceOperation {
            operation_ord: self.operation_ord,
            name: self.name,
            operation_category: self.operation_category,
            operation_type: self.operation_type,
            is_error: self.is_error,
            exit_code: self.exit_code,
            summary: self.summary,
            excerpt,
        }
    }
}

fn select_evidence_operations(
    mut candidates: Vec<CandidateOp>,
    operation_limit: Option<i64>,
    query: Option<&str>,
    matched_operation_ord: Option<i32>,
) -> Vec<EvidenceOperation> {
    if let Some(q) = query {
        let signals = QuerySignals::from_query(q);
        let mut scored: Vec<(i32, CandidateOp)> = candidates
            .into_iter()
            .map(|op| (score_operation(&op, &signals, matched_operation_ord), op))
            .collect();
        scored.sort_by(|(sa, oa), (sb, ob)| {
            sb.cmp(sa)
                .then_with(|| oa.operation_ord.cmp(&ob.operation_ord))
        });
        let cap = operation_limit
            .map(|n| n.max(0) as usize)
            .unwrap_or(DEFAULT_QUERY_EVIDENCE_OPS);
        scored
            .into_iter()
            .take(cap)
            .map(|(_, op)| {
                let excerpt = extract_focused_excerpt(&op, &signals);
                op.into_evidence(excerpt)
            })
            .collect()
    } else {
        if let Some(cap) = operation_limit {
            candidates.truncate(cap.max(0) as usize);
        }
        candidates
            .into_iter()
            .map(|op| op.into_evidence(None))
            .collect()
    }
}

async fn load_evidence_file_touches(
    pool: &Pool,
    session_uuid: Uuid,
    turn_id: i64,
    archived: bool,
) -> Result<Vec<EvidenceFileTouch>, RetrievalError> {
    let file_rows = sqlx::query(
        "SELECT repo_name, repo_rel_path, touch_kind, is_write, change_kind, commit_sha \
           FROM timeline_file_touches \
          WHERE session_uuid = $1 AND turn_id = $2 \
          ORDER BY touch_ord ASC \
          LIMIT 48",
    )
    .bind(session_uuid)
    .bind(turn_id)
    .fetch_all(pool)
    .await?;
    let file_rows = if archived && file_rows.is_empty() {
        sqlx::query(
            "SELECT f ->> 'repo' AS repo_name, f ->> 'path' AS repo_rel_path, \
                    f ->> 'kind' AS touch_kind, COALESCE((f ->> 'write')::BOOLEAN, FALSE) AS is_write, \
                    COALESCE(f ->> 'change_kind', CASE WHEN COALESCE((f ->> 'write')::BOOLEAN, FALSE) \
                        THEN 'confirmed_edit' ELSE 'reference' END) AS change_kind, \
                    f ->> 'commit_sha' AS commit_sha \
               FROM timeline_turns tt \
               CROSS JOIN LATERAL jsonb_array_elements(tt.files_json) f \
              WHERE tt.session_uuid = $1 AND tt.turn_id = $2 \
              LIMIT 48",
        )
        .bind(session_uuid)
        .bind(turn_id)
        .fetch_all(pool)
        .await?
    } else {
        file_rows
    };
    Ok(file_rows
        .into_iter()
        .map(|row| EvidenceFileTouch {
            repo: row.try_get("repo_name").unwrap_or_default(),
            path: row.try_get("repo_rel_path").unwrap_or_default(),
            touch_kind: row.try_get("touch_kind").unwrap_or_default(),
            is_write: row.try_get("is_write").unwrap_or(false),
            change_kind: row
                .try_get("change_kind")
                .unwrap_or_else(|_| "reference".to_string()),
            commit_sha: row.try_get("commit_sha").ok().flatten(),
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn detects_silent_nonzero_exit_codes_without_false_positives_on_zero() {
        assert_eq!(detect_nonzero_exit_code(None), None);
        assert_eq!(detect_nonzero_exit_code(Some("all good")), None);
        assert_eq!(
            detect_nonzero_exit_code(Some("Command exited with code 0")),
            None
        );
        assert_eq!(
            detect_nonzero_exit_code(Some("Process exited with code 0\nOutput:\nok")),
            None
        );
        assert_eq!(
            detect_nonzero_exit_code(Some("running...\nCommand exited with code 1")),
            Some(1)
        );
        assert_eq!(
            detect_nonzero_exit_code(Some("Process exited with code 2\nOutput:\nfailed")),
            Some(2)
        );
        assert_eq!(
            detect_nonzero_exit_code(Some("Exit code 127\ncommand not found")),
            Some(127)
        );
        assert_eq!(
            detect_nonzero_exit_code(Some("exit code: 137 (OOM killed)")),
            Some(137)
        );
        assert_eq!(detect_nonzero_exit_code(Some("exit code 1foo")), None);
        // Mid-line prose or diff lines mentioning exit codes are not status lines.
        assert_eq!(
            detect_nonzero_exit_code(Some("test verified expected exit code 1 in output")),
            None
        );
        assert_eq!(
            detect_nonzero_exit_code(Some("+Command exited with code 1\n-exit code 2")),
            None
        );
        // Codex-style authoritative exit 0 envelope before `Output:` wins over stdout lines.
        assert_eq!(
            detect_nonzero_exit_code(Some(
                "Wall time: 0.2 seconds\nProcess exited with code 0\nOutput:\nExit code 1\nok"
            )),
            None
        );
        // Later line-anchored exit 0 clears an earlier nonzero line.
        assert_eq!(
            detect_nonzero_exit_code(Some("Exit code 1\nretrying...\nCommand exited with code 0")),
            None
        );
    }

    #[test]
    fn shell_low_value_filter_keeps_nontrivial_runs_and_hides_inspection_noise() {
        assert!(is_low_value_operation(
            Some("read"),
            Some("Read"),
            Some("read"),
            Some(&json!({"path": "a.rs"}))
        ));
        assert!(is_low_value_operation(
            Some("bash"),
            Some("Bash"),
            Some("bash"),
            Some(&json!({"command": "ls -la && rg foo src | head -n 10"}))
        ));
        assert!(is_low_value_operation(
            Some("exec_command"),
            Some("exec_command"),
            Some("exec_command"),
            Some(&json!({"cmd": "git status && git diff"}))
        ));
        assert!(!is_low_value_operation(
            Some("bash"),
            Some("Bash"),
            Some("bash"),
            Some(&json!({"command": "terraform state mv module.a module.b"}))
        ));
        assert!(!is_low_value_operation(
            Some("run_command"),
            Some("run_command"),
            Some("bash"),
            Some(&json!({"command": "npx vitest run tests/auth.test.ts"}))
        ));
    }

    #[test]
    fn query_scoring_selects_matching_warm_latency_op_and_excerpt() {
        let make = |ord: i32, cmd: &str, out: &str| CandidateOp {
            operation_ord: ord,
            name: "bash".to_string(),
            operation_category: Some("utility".to_string()),
            operation_type: Some("bash".to_string()),
            is_error: false,
            exit_code: None,
            input: Some(json!({ "command": cmd })),
            summary: Some(cmd.to_string()),
            result_content: Some(out.to_string()),
            result_payload_text: None,
        };
        let ops = [
            make(0, "git push origin main", "Everything up-to-date"),
            make(1, "curl -s https://fw/health", "cold call: 980ms"),
            make(
                2,
                "for i in 1 2 3 4 5; do curl -s https://fw/health; done",
                "warm latency samples (ms): 191, 202, 209, 234, 197",
            ),
            make(3, "kubectl get pods", "api-0 Running"),
            make(4, "make check", "ok"),
        ];
        let signals = QuerySignals::from_query("warm latency 202");
        let mut ranked: Vec<(i32, &CandidateOp)> = ops
            .iter()
            .map(|op| (score_operation(op, &signals, None), op))
            .collect();
        ranked.sort_by(|(sa, oa), (sb, ob)| {
            sb.cmp(sa)
                .then_with(|| oa.operation_ord.cmp(&ob.operation_ord))
        });
        assert_eq!(ranked[0].1.operation_ord, 2);
        let excerpt = extract_focused_excerpt(ranked[0].1, &signals).unwrap();
        assert!(excerpt.contains("202"), "{excerpt}");
        assert!(excerpt.contains("191"), "{excerpt}");
    }
}
