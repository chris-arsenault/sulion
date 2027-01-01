use std::collections::{HashMap, HashSet};

use super::*;

const MAX_CONTEXT_HEADER_CHARS: usize = 200;
const MAX_COMMANDS_IN_HEADER: usize = 6;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) struct TurnEmbeddingContext {
    pub(super) repo: Option<String>,
    pub(super) plan_title: Option<String>,
    pub(super) phase_title: Option<String>,
    pub(super) topic_subject: Option<String>,
    pub(super) commands: Vec<String>,
}

pub(super) fn supports_structural_context(kind: SourceKind) -> bool {
    matches!(
        kind,
        SourceKind::UserPrompt | SourceKind::AssistantText | SourceKind::TurnDigest
    )
}

/// Formats the embedding input ONLY (never persisted to DB or shown in quotes)
/// by prepending a compact, bounded structural header for eligible prose kinds.
pub(super) fn format_embedding_input(
    kind: SourceKind,
    raw_text: &str,
    ctx: &TurnEmbeddingContext,
) -> String {
    if raw_text.trim().is_empty() {
        return String::new();
    }
    if !supports_structural_context(kind) {
        return raw_text.to_string();
    }
    let header = build_context_header(ctx);
    if header.is_empty() {
        return raw_text.to_string();
    }
    format!("[{header}]\n{raw_text}")
}

fn clean(s: &Option<String>) -> Option<&str> {
    s.as_deref().map(str::trim).filter(|v| !v.is_empty())
}

fn build_context_header(ctx: &TurnEmbeddingContext) -> String {
    let mut parts = Vec::new();
    if let Some(repo) = clean(&ctx.repo) {
        parts.push(format!("repo: {repo}"));
    }
    match (clean(&ctx.plan_title), clean(&ctx.phase_title)) {
        (Some(plan), Some(phase)) => parts.push(format!("plan: {plan} / {phase}")),
        (Some(plan), None) => parts.push(format!("plan: {plan}")),
        (None, Some(phase)) => parts.push(format!("phase: {phase}")),
        (None, None) => {}
    }
    if let Some(topic) = clean(&ctx.topic_subject) {
        parts.push(format!("topic: {topic}"));
    }
    let mut cmds = Vec::new();
    for cmd in &ctx.commands {
        let trimmed = cmd.trim();
        if !trimmed.is_empty() && !cmds.contains(&trimmed) {
            cmds.push(trimmed);
            if cmds.len() >= MAX_COMMANDS_IN_HEADER {
                break;
            }
        }
    }
    if !cmds.is_empty() {
        parts.push(format!("tools: {}", cmds.join(", ")));
    }
    if parts.is_empty() {
        return String::new();
    }
    truncate_chars(&parts.join(" | "), MAX_CONTEXT_HEADER_CHARS)
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max_chars.saturating_sub(3)).collect();
    out.push_str("...");
    out
}

/// Returns true when a shell command consists solely of read/navigation/polling
/// mechanics (e.g., `ls`, `rg`, `cat`, `git status`, `echo`, `sleep`) with no
/// non-trivial tooling invocation.
pub(crate) fn is_low_value_shell_command(cmd: &str) -> bool {
    extract_command_prefixes(cmd).is_empty()
}

/// Extracts compact, deduplicated, non-trivial command prefixes from a shell
/// command string, skipping pure read/navigation mechanics.
pub(super) fn extract_command_prefixes(raw_command: &str) -> Vec<String> {
    let mut out = Vec::new();
    let unwrapped = unwrap_shell_invocation(raw_command.trim());
    for segment in split_unquoted(&unwrapped) {
        if let Some(prefix) = parse_segment_prefix(&segment) {
            if !out.contains(&prefix) {
                out.push(prefix);
                if out.len() >= MAX_COMMANDS_IN_HEADER {
                    break;
                }
            }
        }
    }
    out
}

fn unwrap_shell_invocation(cmd: &str) -> String {
    let tokens = shell_tokens(cmd);
    if tokens.len() >= 3
        && matches!(basename(&tokens[0]), "bash" | "sh" | "zsh")
        && matches!(tokens[1].as_str(), "-c" | "-lc" | "-cl")
    {
        return tokens[2..].join(" ");
    }
    cmd.to_string()
}

fn split_unquoted(cmd: &str) -> Vec<String> {
    let (mut out, mut cur, mut quote) = (Vec::new(), String::new(), None);
    let mut chars = cmd.chars().peekable();
    while let Some(ch) = chars.next() {
        match quote {
            Some(q) => {
                if ch == q {
                    quote = None;
                }
                cur.push(ch);
            }
            None if matches!(ch, '\'' | '"') => {
                quote = Some(ch);
                cur.push(ch);
            }
            None if ch == ';' || ch == '\n' || ch == '|' => {
                if ch == '|' && chars.peek() == Some(&'|') {
                    chars.next();
                }
                if !cur.trim().is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            None if ch == '&' && chars.peek() == Some(&'&') => {
                chars.next();
                if !cur.trim().is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            None => cur.push(ch),
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur);
    }
    out
}

fn shell_tokens(segment: &str) -> Vec<String> {
    let (mut out, mut cur, mut quote) = (Vec::new(), String::new(), None);
    for ch in segment.chars() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => cur.push(ch),
            None if matches!(ch, '\'' | '"') => quote = Some(ch),
            None if ch.is_whitespace() => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            None => cur.push(ch),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn parse_segment_prefix(segment: &str) -> Option<String> {
    let tokens = shell_tokens(segment);
    let mut i = 0;
    while i < tokens.len() {
        let tok = &tokens[i];
        if is_env_var(tok) {
            i += 1;
            continue;
        }
        match basename(tok) {
            "env" | "sudo" | "nohup" | "time" | "command" => i += 1,
            "timeout" => i += 2,
            "with-cred" => {
                i += 1;
                while i < tokens.len() && tokens[i] != "--" {
                    i += 1;
                }
                if i < tokens.len() {
                    i += 1;
                }
            }
            _ => break,
        }
    }
    let rest = tokens.get(i..)?;
    let cmd = basename(rest.first()?);
    if cmd.is_empty() || is_skipped_command(cmd) {
        return None;
    }
    let args = &rest[1..];
    if let Some(unwrapped) = unwrap_runner(cmd, args) {
        return unwrapped;
    }
    if cmd == "git" {
        let sub = git_subcommand(args)?;
        return (!is_skipped_git_sub(sub)).then(|| format!("git {sub}"));
    }
    if matches!(
        cmd,
        "terraform"
            | "tofu"
            | "aws"
            | "gcloud"
            | "az"
            | "kubectl"
            | "docker"
            | "helm"
            | "gh"
            | "sulion"
    ) {
        let mut parts = vec![cmd];
        for tok in args {
            if parts.len() >= 3 || !is_subword(tok) {
                break;
            }
            parts.push(tok);
        }
        return Some(parts.join(" "));
    }
    if matches!(
        cmd,
        "cargo"
            | "make"
            | "just"
            | "npm"
            | "pnpm"
            | "yarn"
            | "go"
            | "uv"
            | "poetry"
            | "sqlx"
            | "alembic"
            | "playwright"
    ) {
        if let Some(sub) = next_subword(args) {
            if sub == "run" {
                if let Some(script) = args.iter().skip(1).find(|t| is_subword(t)) {
                    return Some(format!("{cmd} run {script}"));
                }
            }
            return Some(format!("{cmd} {sub}"));
        }
    }
    Some(cmd.to_string())
}

fn unwrap_runner(cmd: &str, args: &[String]) -> Option<Option<String>> {
    match cmd {
        "npx" => {
            let tool = basename(args.iter().find(|t| !t.starts_with('-'))?);
            Some((!is_skipped_command(tool)).then(|| tool.to_string()))
        }
        "python" | "python3" if args.first().map(String::as_str) == Some("-m") => {
            let module = args.get(1)?.as_str();
            is_subword(module).then(|| Some(module.to_string()))
        }
        "uv" | "poetry" | "pnpm" | "yarn" => {
            let candidate = if args.first().map(String::as_str) == Some("run") {
                args.get(1)
            } else {
                args.first()
            }?;
            let tool = basename(candidate);
            matches!(
                tool,
                "pytest" | "vitest" | "jest" | "playwright" | "mypy" | "ruff"
            )
            .then(|| Some(tool.to_string()))
        }
        _ => None,
    }
}

fn basename(tok: &str) -> &str {
    tok.rsplit('/').next().unwrap_or(tok)
}

fn is_env_var(tok: &str) -> bool {
    tok.split_once('=').is_some_and(|(k, _)| {
        !k.is_empty()
            && !k.starts_with(|c: char| c.is_ascii_digit())
            && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

fn next_subword(args: &[String]) -> Option<&str> {
    args.iter()
        .find(|t| !t.starts_with('-'))
        .filter(|t| is_subword(t))
        .map(String::as_str)
}

fn git_subcommand(args: &[String]) -> Option<&str> {
    let mut i = 0;
    while i < args.len() {
        let tok = args[i].as_str();
        if matches!(
            tok,
            "-C" | "-c" | "--git-dir" | "--work-tree" | "--namespace"
        ) {
            i += 2;
            continue;
        }
        if tok.starts_with('-') {
            i += 1;
            continue;
        }
        return is_subword(tok).then_some(tok);
    }
    None
}

fn is_subword(tok: &str) -> bool {
    !tok.is_empty()
        && !tok.starts_with('-')
        && tok
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ':'))
}

fn is_skipped_command(cmd: &str) -> bool {
    matches!(
        cmd,
        "ls" | "rg"
            | "grep"
            | "egrep"
            | "fgrep"
            | "cat"
            | "bat"
            | "sed"
            | "awk"
            | "head"
            | "tail"
            | "pwd"
            | "wc"
            | "find"
            | "fd"
            | "tree"
            | "cd"
            | "echo"
            | "printf"
            | "true"
            | "false"
            | "test"
            | "["
            | "[["
            | "which"
            | "stat"
            | "file"
            | "sort"
            | "uniq"
            | "cut"
            | "tr"
            | "tee"
            | "xargs"
            | "jq"
            | "less"
            | "more"
            | "mkdir"
            | "touch"
            | "diff"
            | "sleep"
    )
}

fn is_skipped_git_sub(sub: &str) -> bool {
    matches!(
        sub,
        "status"
            | "diff"
            | "log"
            | "show"
            | "branch"
            | "rev-parse"
            | "ls-files"
            | "blame"
            | "grep"
            | "describe"
            | "config"
            | "remote"
            | "tag"
            | "reflog"
    )
}

/// Loads batched structural context (repo, plan/phase title, topic subject,
/// non-trivial commands) for a slice of pending embedding sources.
pub(super) async fn load_turn_contexts(
    pool: &Pool,
    sources: &[EmbeddingSource],
) -> Result<HashMap<(Uuid, i64), TurnEmbeddingContext>, RetrievalError> {
    let mut contexts: HashMap<(Uuid, i64), TurnEmbeddingContext> = HashMap::new();
    let mut turn_pairs = Vec::new();
    let mut seen_turns = HashSet::new();
    let mut session_ids = Vec::new();
    let mut seen_sessions = HashSet::new();

    for source in sources {
        if !supports_structural_context(source.source_kind) {
            continue;
        }
        let Some(turn_id) = source.turn_id else {
            continue;
        };
        let key = (source.session_uuid, turn_id);
        let entry = contexts.entry(key).or_default();
        if entry.repo.is_none() {
            entry.repo = source.repo_name.clone();
        }
        if seen_turns.insert(key) {
            turn_pairs.push(key);
        }
        if seen_sessions.insert(source.session_uuid) {
            session_ids.push(source.session_uuid);
        }
    }
    if turn_pairs.is_empty() {
        return Ok(contexts);
    }

    let turn_sessions: Vec<Uuid> = turn_pairs.iter().map(|(s, _)| *s).collect();
    let turn_ids: Vec<i64> = turn_pairs.iter().map(|(_, t)| *t).collect();
    load_turn_commands(pool, &turn_sessions, &turn_ids, &mut contexts).await?;
    load_turn_topics(pool, &turn_sessions, &turn_ids, &mut contexts).await?;
    load_turn_plans(pool, &session_ids, &turn_sessions, &turn_ids, &mut contexts).await?;
    Ok(contexts)
}

async fn load_turn_commands(
    pool: &Pool,
    turn_sessions: &[Uuid],
    turn_ids: &[i64],
    contexts: &mut HashMap<(Uuid, i64), TurnEmbeddingContext>,
) -> Result<(), RetrievalError> {
    let rows: Vec<(Uuid, i64, Option<String>)> = sqlx::query_as(
        "SELECT o.session_uuid, o.turn_id, \
                COALESCE(o.input->>'cmd', o.input->>'command') AS command \
           FROM timeline_operations o \
           JOIN UNNEST($1::UUID[], $2::BIGINT[]) AS bt(session_uuid, turn_id) \
             ON bt.session_uuid = o.session_uuid AND bt.turn_id = o.turn_id \
          WHERE o.input IS NOT NULL \
            AND (o.input ? 'cmd' OR o.input ? 'command') \
          ORDER BY o.session_uuid, o.turn_id, o.operation_ord ASC",
    )
    .bind(turn_sessions)
    .bind(turn_ids)
    .fetch_all(pool)
    .await?;

    for (session_uuid, turn_id, command) in rows {
        let (Some(command), Some(ctx)) = (command, contexts.get_mut(&(session_uuid, turn_id)))
        else {
            continue;
        };
        for prefix in extract_command_prefixes(&command) {
            if ctx.commands.len() >= MAX_COMMANDS_IN_HEADER {
                break;
            }
            if !ctx.commands.contains(&prefix) {
                ctx.commands.push(prefix);
            }
        }
    }
    Ok(())
}

async fn load_turn_topics(
    pool: &Pool,
    turn_sessions: &[Uuid],
    turn_ids: &[i64],
    contexts: &mut HashMap<(Uuid, i64), TurnEmbeddingContext>,
) -> Result<(), RetrievalError> {
    let rows: Vec<(Uuid, i64, String)> = sqlx::query_as(
        "SELECT DISTINCT ON (bt.session_uuid, bt.turn_id) \
                bt.session_uuid, bt.turn_id, st.subject \
           FROM UNNEST($1::UUID[], $2::BIGINT[]) AS bt(session_uuid, turn_id) \
           JOIN session_topics st \
             ON st.session_uuid = bt.session_uuid \
            AND bt.turn_id = ANY(st.turn_ids) \
           JOIN closed_topic_sessions cts \
             ON (cts.session_uuid, cts.generation, cts.revision) \
              = (st.session_uuid, st.generation, st.revision) \
          ORDER BY bt.session_uuid, bt.turn_id, st.first_turn ASC",
    )
    .bind(turn_sessions)
    .bind(turn_ids)
    .fetch_all(pool)
    .await?;

    for (session_uuid, turn_id, subject) in rows {
        if let Some(ctx) = contexts.get_mut(&(session_uuid, turn_id)) {
            ctx.topic_subject = Some(subject);
        }
    }
    Ok(())
}

async fn load_turn_plans(
    pool: &Pool,
    session_ids: &[Uuid],
    turn_sessions: &[Uuid],
    turn_ids: &[i64],
    contexts: &mut HashMap<(Uuid, i64), TurnEmbeddingContext>,
) -> Result<(), RetrievalError> {
    let rows: Vec<(Uuid, i64, String, Option<String>)> = sqlx::query_as(
        "WITH RECURSIVE batch_sessions AS ( \
             SELECT DISTINCT cs.session_uuid, cs.pty_session_id, so.tenant_id \
               FROM claude_sessions cs \
               JOIN session_owners so ON so.id = cs.owner_id \
              WHERE cs.session_uuid = ANY($1::UUID[]) \
         ), candidate_nodes AS ( \
             SELECT DISTINCT n.id AS node_id, bs.tenant_id \
               FROM plan_nodes n \
               JOIN batch_sessions bs \
                 ON n.created_by_agent_session_uuid = bs.session_uuid \
                AND owner_visible(n.owner_id, bs.tenant_id) \
             UNION \
             SELECT DISTINCT n.id, bs.tenant_id \
               FROM plan_attachments a \
               JOIN plan_nodes n ON n.id = a.node_id \
               JOIN batch_sessions bs \
                 ON (a.agent_session_uuid = bs.session_uuid \
                     OR (bs.pty_session_id IS NOT NULL AND a.pty_session_id = bs.pty_session_id)) \
                AND owner_visible(n.owner_id, bs.tenant_id) \
             UNION \
             SELECT DISTINCT n.id, bs.tenant_id \
               FROM plan_events e \
               JOIN plan_nodes n ON n.id = e.node_id \
               JOIN batch_sessions bs \
                 ON e.agent_session_uuid = bs.session_uuid \
                AND owner_visible(n.owner_id, bs.tenant_id) \
         ), anc AS ( \
             SELECT cn.node_id AS start_id, n.id, n.parent_id, n.title, cn.tenant_id, ARRAY[n.id] AS path \
               FROM candidate_nodes cn \
               JOIN plan_nodes n ON n.id = cn.node_id \
             UNION ALL \
             SELECT a.start_id, p.id, p.parent_id, p.title, a.tenant_id, a.path || p.id \
               FROM anc a \
               JOIN plan_nodes p ON p.id = a.parent_id \
              WHERE NOT (p.id = ANY(a.path)) \
         ), candidate_roots AS ( \
             SELECT DISTINCT id AS root_id, title AS root_title, tenant_id \
               FROM anc \
              WHERE parent_id IS NULL \
         ) \
         SELECT DISTINCT ON (prov.session_uuid, prov.turn_id) \
                prov.session_uuid, \
                prov.turn_id, \
                cr.root_title AS plan_title, \
                CASE WHEN prov.node_id <> cr.root_id THEN n.title ELSE NULL END AS phase_title \
           FROM candidate_roots cr \
           CROSS JOIN LATERAL plan_turn_provenance(cr.root_id) prov \
           JOIN batch_sessions bs \
             ON bs.session_uuid = prov.session_uuid \
            AND bs.tenant_id = cr.tenant_id \
           JOIN UNNEST($2::UUID[], $3::BIGINT[]) AS bt(session_uuid, turn_id) \
             ON bt.session_uuid = prov.session_uuid AND bt.turn_id = prov.turn_id \
           LEFT JOIN plan_nodes n ON n.id = prov.node_id \
          ORDER BY prov.session_uuid, prov.turn_id, (prov.node_id = cr.root_id) ASC, cr.root_title ASC",
    )
    .bind(session_ids)
    .bind(turn_sessions)
    .bind(turn_ids)
    .fetch_all(pool)
    .await?;

    for (session_uuid, turn_id, plan_title, phase_title) in rows {
        if let Some(ctx) = contexts.get_mut(&(session_uuid, turn_id)) {
            ctx.plan_title = Some(plan_title);
            ctx.phase_title = phase_title;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_nontrivial_commands_and_skips_read_nav_mechanics() {
        assert_eq!(
            extract_command_prefixes(
                "/bin/bash -lc 'terraform state mv module.old module.new && npx vitest run src/foo.test.ts'"
            ),
            vec!["terraform state mv", "vitest"]
        );
        assert_eq!(
            extract_command_prefixes("cd backend && cargo test --lib | tail -n 20"),
            vec!["cargo test"]
        );
        assert_eq!(
            extract_command_prefixes(
                "rg foo backend/src && git status && git diff && ls -la && cat README.md"
            ),
            Vec::<String>::new()
        );
        assert_eq!(
            extract_command_prefixes("git log -n 5 && git rebase origin/main"),
            vec!["git rebase"]
        );
        assert_eq!(
            extract_command_prefixes("FOO=1 with-cred -- aws ecs describe-services --cluster prod"),
            vec!["aws ecs describe-services"]
        );
        assert_eq!(
            extract_command_prefixes("kubectl rollout restart deploy/api && make validate-deploy"),
            vec!["kubectl rollout restart", "make validate-deploy"]
        );
        assert_eq!(
            extract_command_prefixes(
                "python3 -m pytest tests/test_api.py -k auth && uv run pytest"
            ),
            vec!["pytest"]
        );
        assert_eq!(
            extract_command_prefixes(
                "sed -n '1,20p' a.rs | head -n 5 | wc -l && find . -name '*.rs' | grep x && pwd"
            ),
            Vec::<String>::new()
        );
        assert_eq!(
            extract_command_prefixes("git -C backend status && git -C ../other diff"),
            Vec::<String>::new()
        );
        assert_eq!(
            extract_command_prefixes("git -C backend commit -m 'fix'"),
            vec!["git commit"]
        );
        assert!(is_low_value_shell_command("rg foo backend/src | head -n 5"));
        assert!(!is_low_value_shell_command("terraform state mv a b"));
    }

    #[test]
    fn formats_bounded_context_header_only_for_eligible_kinds() {
        let ctx = TurnEmbeddingContext {
            repo: Some("sulion".to_string()),
            plan_title: Some("Titan V2 Cutover".to_string()),
            phase_title: Some("Phase 1".to_string()),
            topic_subject: Some("Embedding migration".to_string()),
            commands: vec![
                "terraform state mv".to_string(),
                "cargo test".to_string(),
                "terraform state mv".to_string(),
            ],
        };
        assert_eq!(
            format_embedding_input(SourceKind::AssistantText, "Reorganized the modules.", &ctx),
            "[repo: sulion | plan: Titan V2 Cutover / Phase 1 | topic: Embedding migration | tools: terraform state mv, cargo test]\nReorganized the modules."
        );
        assert_eq!(
            format_embedding_input(SourceKind::ToolError, "exit 1", &ctx),
            "exit 1"
        );
        assert_eq!(
            format_embedding_input(SourceKind::Summary, "summary body", &ctx),
            "summary body"
        );
        assert_eq!(
            format_embedding_input(SourceKind::UserPrompt, "   \n  ", &ctx),
            ""
        );

        let huge = TurnEmbeddingContext {
            repo: Some("sulion".to_string()),
            plan_title: Some("A".repeat(150)),
            phase_title: Some("B".repeat(150)),
            topic_subject: Some("C".repeat(150)),
            commands: vec!["terraform state mv".to_string()],
        };
        let bounded = format_embedding_input(SourceKind::TurnDigest, "body", &huge);
        let header_line = bounded.lines().next().unwrap();
        assert!(header_line.chars().count() <= MAX_CONTEXT_HEADER_CHARS + 2);
        assert!(header_line.ends_with("...]"));
    }
}
