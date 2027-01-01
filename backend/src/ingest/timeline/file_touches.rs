use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

use serde_json::Value;

use crate::workspace;

use super::{TimelineFileTouch, TimelineToolPair};

#[derive(Debug, Clone)]
pub struct FileTouchContext {
    pub repo_name: String,
    pub repo_root: PathBuf,
    pub working_dir: PathBuf,
}

struct TouchMeta<'a> {
    touch_kind: &'a str,
    is_write: bool,
    change_kind: &'a str,
    commit_sha: Option<String>,
}

struct TouchCollector<'a> {
    context: &'a FileTouchContext,
    repo_root: PathBuf,
    seen: HashSet<(String, String)>,
    touches: Vec<TimelineFileTouch>,
}

impl<'a> TouchCollector<'a> {
    fn new(context: &'a FileTouchContext) -> Self {
        Self {
            context,
            repo_root: lexical_normalize(&context.repo_root),
            seen: HashSet::new(),
            touches: Vec::new(),
        }
    }

    fn push(&mut self, raw: &str, dir_override: Option<Option<&Path>>, meta: TouchMeta<'_>) {
        let Some(path) = normalize_candidate(self.context, &self.repo_root, raw, dir_override)
        else {
            return;
        };
        if !self
            .seen
            .insert((path.clone(), meta.touch_kind.to_string()))
        {
            return;
        }
        self.touches.push(TimelineFileTouch {
            repo: self.context.repo_name.clone(),
            path,
            touch_kind: meta.touch_kind.to_string(),
            is_write: meta.is_write,
            change_kind: meta.change_kind.to_string(),
            commit_sha: meta.commit_sha,
        });
    }
}

pub fn extract_file_touches(
    pair: &TimelineToolPair,
    context: Option<&FileTouchContext>,
) -> Vec<TimelineFileTouch> {
    let Some(context) = context else {
        return Vec::new();
    };
    let mut out = TouchCollector::new(context);
    let touch_kind = touch_kind_for_pair(pair);
    let result_content = pair.result.as_ref().and_then(|r| r.content.as_deref());
    let is_command = is_command_pair(pair);
    let op_failed = pair.is_error
        || pair.result.as_ref().is_some_and(|r| r.is_error)
        || (is_command && crate::retrieval::detect_nonzero_exit_code(result_content).is_some());
    let edit_confirmed = !op_failed && !pair.is_pending;
    let (write_kind, write_flag) = if edit_confirmed {
        ("confirmed_edit", true)
    } else {
        ("attempted_edit", false)
    };
    let (struct_kind, struct_write) = if is_write_pair(pair) {
        (write_kind, write_flag)
    } else {
        ("reference", false)
    };

    if let Some(Value::Object(input)) = &pair.input {
        for key in ["path", "file_path", "old_path", "new_path"] {
            if let Some(value) = input.get(key).and_then(Value::as_str) {
                out.push(
                    value,
                    None,
                    TouchMeta {
                        touch_kind,
                        is_write: struct_write,
                        change_kind: struct_kind,
                        commit_sha: None,
                    },
                );
            }
        }
        for key in ["paths", "files"] {
            if let Some(Value::Array(values)) = input.get(key) {
                for value in values.iter().filter_map(Value::as_str) {
                    out.push(
                        value,
                        None,
                        TouchMeta {
                            touch_kind,
                            is_write: struct_write,
                            change_kind: struct_kind,
                            commit_sha: None,
                        },
                    );
                }
            }
        }
        if let Some(Value::Array(entries)) = input.get("file_edits") {
            for entry in entries.iter().filter_map(Value::as_object) {
                for key in ["path", "old_path"] {
                    if let Some(value) = entry.get(key).and_then(Value::as_str) {
                        out.push(
                            value,
                            None,
                            TouchMeta {
                                touch_kind: "write",
                                is_write: write_flag,
                                change_kind: write_kind,
                                commit_sha: None,
                            },
                        );
                    }
                }
            }
        }
    }

    let has_structured_edits = matches!(
        pair.input.as_ref().and_then(|input| input.get("file_edits")),
        Some(Value::Array(entries)) if !entries.is_empty()
    );
    if is_command_pair(pair) && !has_structured_edits {
        if let Some(command) = command_text(pair.input.as_ref()) {
            extract_command_touches(
                &mut out,
                command,
                result_content,
                edit_confirmed,
                touch_kind,
            );
        }
    }
    out.touches
}

fn extract_command_touches(
    out: &mut TouchCollector<'_>,
    command: &str,
    result_content: Option<&str>,
    succeeded: bool,
    touch_kind: &str,
) {
    let mut current_dir: Option<PathBuf> = Some(lexical_normalize(&out.context.working_dir));
    let mut dir_switched = false;
    let mut has_in_repo_git_commit = false;
    let start_idx = out.touches.len();

    let unwrapped = unwrap_shell_wrapper(command.trim());
    for segment in split_command_segments(&unwrapped) {
        if let Some(cd_target) = parse_cd_target(&segment) {
            current_dir = cd_target
                .as_deref()
                .and_then(|target| resolve_dir(current_dir.as_deref(), target));
            dir_switched = true;
            continue;
        }
        let git = parse_git_segment(&segment, current_dir.as_deref());
        let effective_override = if let Some(ref git_dir) = git.dir_override {
            Some(git_dir.as_deref())
        } else if dir_switched {
            Some(current_dir.as_deref())
        } else {
            None
        };
        if git.is_commit {
            let commit_dir = git
                .dir_override
                .as_ref()
                .map(|opt| opt.as_deref())
                .unwrap_or_else(|| current_dir.as_deref());
            if commit_dir.is_some_and(|dir| dir.starts_with(&out.repo_root)) {
                has_in_repo_git_commit = true;
            }
        }
        for (idx, raw) in segment.split_whitespace().enumerate() {
            if git.skip_tokens.contains(&idx) {
                continue;
            }
            if let Some(token) = clean_command_token(raw).filter(|tok| is_path_like_token(tok)) {
                out.push(
                    token,
                    effective_override,
                    TouchMeta {
                        touch_kind,
                        is_write: false,
                        change_kind: "reference",
                        commit_sha: None,
                    },
                );
            }
        }
    }

    if has_in_repo_git_commit && succeeded {
        if let Some(sha) = extract_git_commit_sha(result_content) {
            for touch in &mut out.touches[start_idx..] {
                touch.change_kind = "committed_ref".to_string();
                touch.commit_sha = Some(sha.clone());
            }
            let repo_root = out.repo_root.clone();
            for path in extract_git_commit_summary_paths(result_content) {
                out.push(
                    path,
                    Some(Some(repo_root.as_path())),
                    TouchMeta {
                        touch_kind,
                        is_write: false,
                        change_kind: "committed_ref",
                        commit_sha: Some(sha.clone()),
                    },
                );
            }
        }
    }
}

fn normalize_candidate(
    context: &FileTouchContext,
    repo_root: &Path,
    raw: &str,
    dir_override: Option<Option<&Path>>,
) -> Option<String> {
    let candidate = raw.trim();
    if candidate.is_empty()
        || candidate.starts_with('-')
        || candidate.starts_with("http://")
        || candidate.starts_with("https://")
        || candidate.starts_with('$')
        || candidate.starts_with('~')
        || candidate.contains('\n')
    {
        return None;
    }
    let rel = if Path::new(candidate).is_absolute() {
        lexical_normalize(Path::new(candidate))
            .strip_prefix(repo_root)
            .ok()?
            .to_string_lossy()
            .into_owned()
    } else {
        if candidate.ends_with('/') {
            return None;
        }
        match dir_override {
            Some(Some(dir)) if dir.starts_with(repo_root) => {
                normalize_relative_candidate(repo_root, dir, candidate)?
            }
            Some(_) => return None,
            None => {
                normalize_relative_candidate(repo_root, repo_root, candidate).or_else(|| {
                    let wd = lexical_normalize(&context.working_dir);
                    normalize_relative_candidate(repo_root, &wd, candidate)
                })?
            }
        }
    };
    if rel.is_empty() || repo_root.join(&rel).is_dir() {
        return None;
    }
    Some(rel)
}

fn normalize_relative_candidate(repo_root: &Path, base: &Path, candidate: &str) -> Option<String> {
    let mut current = base.to_path_buf();
    for component in Path::new(candidate).components() {
        match component {
            Component::CurDir => {}
            Component::Normal(segment) => current.push(segment),
            Component::ParentDir => {
                if current == repo_root || !current.pop() {
                    return None;
                }
            }
            Component::Prefix(_) | Component::RootDir => return None,
        }
    }
    let rel = current
        .strip_prefix(repo_root)
        .ok()?
        .to_string_lossy()
        .into_owned();
    if rel.is_empty() {
        return None;
    }
    let (_, rel) = workspace::resolve_in_repo(repo_root, &rel).ok()?;
    Some(rel)
}

fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

fn resolve_dir(base: Option<&Path>, target: &str) -> Option<PathBuf> {
    let trimmed = target.trim();
    if trimmed.is_empty() || trimmed == "-" || trimmed.starts_with(['~', '$']) {
        return None;
    }
    let path = Path::new(trimmed);
    if path.is_absolute() {
        Some(lexical_normalize(path))
    } else {
        base.map(|dir| lexical_normalize(&dir.join(path)))
    }
}

fn unwrap_shell_wrapper(cmd: &str) -> String {
    let (mut tokens, mut cur, mut quote) = (Vec::new(), String::new(), None);
    for ch in cmd.chars() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => cur.push(ch),
            None if matches!(ch, '\'' | '"') => quote = Some(ch),
            None if ch.is_whitespace() => {
                if !cur.is_empty() {
                    tokens.push(std::mem::take(&mut cur));
                }
            }
            None => cur.push(ch),
        }
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    if tokens.len() >= 3
        && matches!(
            tokens[0].rsplit('/').next().unwrap_or(tokens[0].as_str()),
            "bash" | "sh" | "zsh"
        )
        && matches!(tokens[1].as_str(), "-c" | "-lc" | "-cl")
    {
        return tokens[2..].join(" ");
    }
    cmd.to_string()
}

fn split_command_segments(cmd: &str) -> Vec<String> {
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
            None if ch == ';' || ch == '\n' => push_segment(&mut out, &mut cur),
            None if (ch == '&' && chars.peek() == Some(&'&'))
                || (ch == '|' && chars.peek() == Some(&'|')) =>
            {
                chars.next();
                push_segment(&mut out, &mut cur);
            }
            None => cur.push(ch),
        }
    }
    push_segment(&mut out, &mut cur);
    out
}

fn push_segment(out: &mut Vec<String>, cur: &mut String) {
    if !cur.trim().is_empty() {
        out.push(std::mem::take(cur));
    }
}

fn is_env_assignment(token: &str) -> bool {
    token.split_once('=').is_some_and(|(k, _)| {
        !k.is_empty()
            && !k.starts_with(|c: char| c.is_ascii_digit())
            && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

fn strip_quotes(token: &str) -> &str {
    token.trim_matches(|ch| matches!(ch, '\'' | '"'))
}

fn parse_cd_target(segment: &str) -> Option<Option<String>> {
    let tokens: Vec<&str> = segment.split_whitespace().collect();
    let mut i = tokens
        .iter()
        .take_while(|tok| is_env_assignment(tok))
        .count();
    if tokens.get(i).copied() != Some("cd") {
        return None;
    }
    i += 1;
    while let Some(&raw) = tokens.get(i) {
        let tok = strip_quotes(raw);
        if tok == "--" {
            return Some(tokens.get(i + 1).map(|t| strip_quotes(t).to_string()));
        }
        if tok.starts_with('-') && tok.len() > 1 {
            i += 1;
            continue;
        }
        return Some(Some(tok.to_string()));
    }
    Some(None)
}

struct GitSegmentInfo {
    dir_override: Option<Option<PathBuf>>,
    skip_tokens: HashSet<usize>,
    is_commit: bool,
}

fn parse_git_segment(segment: &str, current_dir: Option<&Path>) -> GitSegmentInfo {
    let tokens: Vec<&str> = segment.split_whitespace().collect();
    let mut info = GitSegmentInfo {
        dir_override: None,
        skip_tokens: HashSet::new(),
        is_commit: false,
    };
    let mut i = tokens
        .iter()
        .take_while(|tok| is_env_assignment(tok) || matches!(**tok, "env" | "sudo" | "command"))
        .count();
    if tokens.get(i).and_then(|cmd| cmd.rsplit('/').next()) != Some("git") {
        return info;
    }
    i += 1;
    let mut effective_dir = current_dir.map(Path::to_path_buf);
    while let Some(&tok) = tokens.get(i) {
        if tok == "-C" {
            info.skip_tokens.insert(i);
            let Some(&dir_tok) = tokens.get(i + 1) else {
                break;
            };
            info.skip_tokens.insert(i + 1);
            effective_dir = resolve_dir(effective_dir.as_deref(), strip_quotes(dir_tok));
            info.dir_override = Some(effective_dir.clone());
            i += 2;
        } else if let Some(dir_tok) = tok.strip_prefix("-C").filter(|d| !d.is_empty()) {
            info.skip_tokens.insert(i);
            effective_dir = resolve_dir(effective_dir.as_deref(), strip_quotes(dir_tok));
            info.dir_override = Some(effective_dir.clone());
            i += 1;
        } else if matches!(tok, "-c" | "--git-dir" | "--work-tree" | "--namespace") {
            info.skip_tokens.insert(i);
            if i + 1 < tokens.len() {
                info.skip_tokens.insert(i + 1);
            }
            i += 2;
        } else if tok.starts_with('-') {
            i += 1;
        } else {
            if tok == "commit" {
                info.is_commit = !tokens[i + 1..].contains(&"--dry-run");
            }
            break;
        }
    }
    info
}

fn extract_git_commit_sha(result_content: Option<&str>) -> Option<String> {
    for line in result_content?.lines() {
        let Some((header, after)) = line
            .trim()
            .strip_prefix('[')
            .and_then(|r| r.split_once(']'))
        else {
            continue;
        };
        if !after.starts_with(' ') || after.trim().is_empty() {
            continue;
        }
        let mut parts = header.split_whitespace();
        let (Some(first), Some(sha)) = (parts.next(), parts.last()) else {
            continue;
        };
        if !first.is_empty()
            && (7..=40).contains(&sha.len())
            && sha.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        {
            return Some(sha.to_string());
        }
    }
    None
}

fn extract_git_commit_summary_paths(result_content: Option<&str>) -> Vec<&str> {
    result_content
        .into_iter()
        .flat_map(str::lines)
        .filter_map(|line| {
            let trimmed = line.trim();
            let rest = trimmed
                .strip_prefix("create mode ")
                .or_else(|| trimmed.strip_prefix("delete mode "))?;
            let (mode, path) = rest.split_once(' ')?;
            (mode.len() == 6 && mode.bytes().all(|b| b.is_ascii_digit()))
                .then_some(path.trim())
                .filter(|p| !p.is_empty())
        })
        .collect()
}

fn touch_kind_for_pair(pair: &TimelineToolPair) -> &'static str {
    if command_text(pair.input.as_ref()).is_some() {
        return "command";
    }
    match pair.operation_type.as_deref().unwrap_or(pair.name.as_str()) {
        "write" | "edit" | "multi_edit" | "apply_patch" | "create" | "update" | "delete"
        | "add" | "remove" => "write",
        "grep" | "glob" | "find" | "list" | "read" | "fetch" | "get" => "inspect",
        "bash" | "exec" | "exec_command" | "run_command" => "command",
        _ => "inspect",
    }
}

fn is_write_pair(pair: &TimelineToolPair) -> bool {
    matches!(
        pair.operation_type.as_deref().unwrap_or(pair.name.as_str()),
        "write"
            | "edit"
            | "multi_edit"
            | "apply_patch"
            | "create"
            | "update"
            | "delete"
            | "add"
            | "remove"
    )
}

fn is_command_pair(pair: &TimelineToolPair) -> bool {
    command_text(pair.input.as_ref()).is_some()
        || matches!(
            pair.operation_type.as_deref().unwrap_or(pair.name.as_str()),
            "bash" | "exec" | "exec_command" | "run_command"
        )
}

fn command_text(input: Option<&Value>) -> Option<&str> {
    let Value::Object(input) = input? else {
        return None;
    };
    input
        .get("command")
        .and_then(Value::as_str)
        .or_else(|| input.get("cmd").and_then(Value::as_str))
}

fn clean_command_token(token: &str) -> Option<&str> {
    let trimmed = token.trim_matches(|ch: char| {
        matches!(
            ch,
            '"' | '\'' | '`' | ',' | ';' | ':' | '(' | ')' | '[' | ']' | '{' | '}' | '|'
        )
    });
    (!trimmed.is_empty()).then_some(trimmed)
}

fn is_path_like_token(token: &str) -> bool {
    if token.is_empty()
        || !token
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '/' | '.' | '_' | '-' | '+' | '@'))
    {
        return false;
    }
    if token.contains('/') {
        return token != "." && token != "..";
    }
    let Some((stem, ext)) = token.rsplit_once('.') else {
        return false;
    };
    !stem.is_empty()
        && stem.chars().any(|ch| ch.is_ascii_alphabetic())
        && (1..=5).contains(&ext.len())
        && ext.chars().all(|ch| ch.is_ascii_alphanumeric())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::ingest::timeline::TimelineToolResult;

    fn context() -> FileTouchContext {
        FileTouchContext {
            repo_name: "alpha".to_string(),
            repo_root: PathBuf::from("/tmp/alpha"),
            working_dir: PathBuf::from("/tmp/alpha/src"),
        }
    }

    fn sulion_context() -> FileTouchContext {
        FileTouchContext {
            repo_name: "sulion".to_string(),
            repo_root: PathBuf::from("/home/sulion/repos/sulion"),
            working_dir: PathBuf::from("/home/sulion/repos/sulion"),
        }
    }

    fn pair(operation_type: &str, input: serde_json::Value) -> TimelineToolPair {
        TimelineToolPair {
            id: "tool-1".to_string(),
            name: operation_type.to_string(),
            raw_name: None,
            operation_type: Some(operation_type.to_string()),
            category: None,
            input: Some(input),
            result: None,
            is_error: false,
            is_pending: false,
            file_touches: Vec::new(),
            subagent: None,
        }
    }

    #[test]
    fn extracts_structured_relative_paths_against_working_dir() {
        let pair = pair("read", json!({ "path": "../Cargo.toml" }));
        assert_eq!(
            extract_file_touches(&pair, Some(&context())),
            vec![TimelineFileTouch {
                repo: "alpha".to_string(),
                path: "Cargo.toml".to_string(),
                touch_kind: "inspect".to_string(),
                is_write: false,
                change_kind: "reference".to_string(),
                commit_sha: None,
            }]
        );
    }

    #[test]
    fn extracts_bash_paths_conservatively() {
        let pair = pair(
            "bash",
            json!({ "command": "cat /tmp/alpha/src/lib.rs && git diff -- src/main.rs /tmp/out.txt" }),
        );
        let touches = extract_file_touches(&pair, Some(&context()));
        assert_eq!(touches.len(), 2);
        assert_eq!(touches[0].path, "src/lib.rs");
        assert_eq!(touches[1].path, "src/main.rs");
        assert!(touches.iter().all(|t| t.change_kind == "reference"));
    }

    #[test]
    fn exec_file_edits_touch_as_writes_and_silence_the_snippet() {
        let pair = pair(
            "apply_patch",
            json!({
                "command": "text(await tools.apply_patch(\"...\")); rng=np.random.default_rng(101); cat /tmp/alpha/src/lib.rs",
                "file_edits": [{ "path": "/tmp/alpha/src/main.rs", "operation": "update" }],
            }),
        );
        assert_eq!(
            extract_file_touches(&pair, Some(&context())),
            vec![TimelineFileTouch {
                repo: "alpha".to_string(),
                path: "src/main.rs".to_string(),
                touch_kind: "write".to_string(),
                is_write: true,
                change_kind: "confirmed_edit".to_string(),
                commit_sha: None,
            }]
        );
    }

    #[test]
    fn failed_and_pending_edits_record_attempted_edit() {
        let mut failed = pair(
            "edit",
            json!({ "file_edits": [{ "path": "/tmp/alpha/src/main.rs", "operation": "update" }] }),
        );
        failed.is_error = true;
        let touches = extract_file_touches(&failed, Some(&context()));
        assert_eq!(touches[0].change_kind, "attempted_edit");
        assert!(!touches[0].is_write);

        let mut pending = pair("write", json!({ "path": "/tmp/alpha/src/new.rs" }));
        pending.is_pending = true;
        let touches = extract_file_touches(&pending, Some(&context()));
        assert_eq!(touches[0].change_kind, "attempted_edit");
        assert!(!touches[0].is_write);
    }

    #[test]
    fn cross_repo_cd_and_git_c_suppress_out_of_repo_relative_paths() {
        let mut cd_pair = pair(
            "bash",
            json!({ "command": "cd ../ahara-nas && git add hosts/nas/network.nix && git commit -m 'fix'" }),
        );
        cd_pair.result = Some(TimelineToolResult {
            content: Some("[main 9f8e7d6] fix\n 1 file changed".to_string()),
            payload: None,
            is_error: false,
        });
        assert!(extract_file_touches(&cd_pair, Some(&sulion_context())).is_empty());

        let git_c_pair = pair(
            "bash",
            json!({ "command": "git -C /home/sulion/repos/ahara-nas diff hosts/nas/network.nix && cat README.md" }),
        );
        let paths: Vec<String> = extract_file_touches(&git_c_pair, Some(&sulion_context()))
            .into_iter()
            .map(|t| t.path)
            .collect();
        assert_eq!(paths, vec!["README.md"]);
    }

    #[test]
    fn in_repo_cd_and_git_commit_resolve_subdirectory_and_record_committed_ref() {
        let mut commit_pair = pair(
            "bash",
            json!({ "command": "cd backend && git add src/lib.rs && git commit -m 'repair attribution'" }),
        );
        commit_pair.result = Some(TimelineToolResult {
            content: Some("[main 1a2b3c4] repair attribution\n 1 file changed\n".to_string()),
            payload: None,
            is_error: false,
        });
        assert_eq!(
            extract_file_touches(&commit_pair, Some(&sulion_context())),
            vec![TimelineFileTouch {
                repo: "sulion".to_string(),
                path: "backend/src/lib.rs".to_string(),
                touch_kind: "command".to_string(),
                is_write: false,
                change_kind: "committed_ref".to_string(),
                commit_sha: Some("1a2b3c4".to_string()),
            }]
        );

        // `-n` on `git commit` is `--no-verify`, NOT `--dry-run`.
        let mut no_verify_pair = pair(
            "bash",
            json!({ "command": "git add backend/src/lib.rs && git commit -n -m 'bypass hooks'" }),
        );
        no_verify_pair.result = Some(TimelineToolResult {
            content: Some("[main abc1234] bypass hooks\n 1 file changed\n".to_string()),
            payload: None,
            is_error: false,
        });
        let touches = extract_file_touches(&no_verify_pair, Some(&sulion_context()));
        assert_eq!(touches[0].change_kind, "committed_ref");
        assert_eq!(touches[0].commit_sha.as_deref(), Some("abc1234"));

        // `--dry-run` is not a real commit.
        let mut dry_run_pair = pair(
            "bash",
            json!({ "command": "git add backend/src/lib.rs && git commit --dry-run -m 'preview'" }),
        );
        dry_run_pair.result = Some(TimelineToolResult {
            content: Some("[main abc1234] preview\n".to_string()),
            payload: None,
            is_error: false,
        });
        let dry_touches = extract_file_touches(&dry_run_pair, Some(&sulion_context()));
        assert_eq!(dry_touches[0].change_kind, "reference");
        assert_eq!(dry_touches[0].commit_sha, None);
    }

    #[test]
    fn structured_edit_mentioning_exit_code_in_result_stays_confirmed_edit() {
        let mut edit_pair = pair(
            "edit",
            json!({ "file_edits": [{ "path": "/tmp/alpha/src/main.rs", "operation": "update" }] }),
        );
        edit_pair.result = Some(TimelineToolResult {
            content: Some("Updated src/main.rs:\nExit code 1\n".to_string()),
            payload: None,
            is_error: false,
        });
        let touches = extract_file_touches(&edit_pair, Some(&context()));
        assert_eq!(touches.len(), 1);
        assert_eq!(touches[0].change_kind, "confirmed_edit");
        assert!(touches[0].is_write);
    }

    #[test]
    fn program_text_and_shell_operators_are_not_paths() {
        for token in [
            "2>/dev/null",
            ">/dev/null",
            "*.cs",
            "!**/bin/**",
            "PYTHONPATH=.",
            "s=open(p).read",
            "open(p,'w').write(s",
            "<noreply@anthropic.com>",
            "xml.etree.ElementTree",
            "ge.run_id",
            "e.plane_code=1",
            "pass.",
            "1.2",
            "3.",
            "np.random.default_rng(101",
            ".",
            "..",
        ] {
            assert!(!is_path_like_token(token), "{token:?} read as a path");
        }
        for token in [
            "src/lib.rs",
            "./run.sh",
            "../Cargo.toml",
            "/tmp/alpha/src/lib.rs",
            "README.md",
            "Cargo.toml",
            "docs/architecture.md",
            "frontend/src",
            "@scope/pkg/index.js",
            "file-name_v2.tsx",
        ] {
            assert!(is_path_like_token(token), "{token:?} not read as a path");
        }
    }

    #[test]
    fn bash_script_lines_yield_only_real_paths() {
        let pair = pair(
            "bash",
            json!({
                "command": "PYTHONPATH=. python3 - <<'EOF' 2>/dev/null\nimport numpy as np\nrng=np.random.default_rng(101)\ns=open('src/lib.rs').read()\nEOF\ncat README.md src/main.rs",
            }),
        );
        let paths: Vec<String> = extract_file_touches(&pair, Some(&context()))
            .into_iter()
            .map(|touch| touch.path)
            .collect();
        assert_eq!(paths, vec!["README.md", "src/main.rs"]);
    }
}
