use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::Value;

pub(super) fn print_search(body: &Value) {
    if let Some(warnings) = body["warnings"].as_array() {
        for warning in warnings.iter().filter_map(Value::as_str) {
            eprintln!("warning: {warning}");
        }
    }
    print_brain_guidance(body);
    let Some(results) = body["results"].as_array() else {
        print_json(body);
        return;
    };
    if results.is_empty() {
        println!("results: none");
        return;
    }
    for (idx, result) in results.iter().enumerate() {
        let source = result["source_kind"].as_str().unwrap_or("unknown");
        let score = result["score"].as_f64().unwrap_or_default();
        let repo = result["repo"].as_str().unwrap_or("-");
        if source == "plan" {
            print_plan_hit(idx, result, repo);
            continue;
        }
        let session = result["agent_session_uuid"].as_str().unwrap_or("-");
        if source == "session_topics" {
            print_topics_hit(idx, result, repo, session);
            continue;
        }
        print_transcript_hit(idx, result, source, score, repo, session);
    }
    if let Some(offset) = body["next_offset"].as_i64() {
        println!("More matching sessions available with --offset {offset}");
    }
}

fn print_brain_guidance(body: &Value) {
    let Some(items) = body["brain_guidance"]
        .as_array()
        .filter(|arr| !arr.is_empty())
    else {
        return;
    };
    println!("Current Brain guidance");
    for item in items {
        let tag = if item["mandatory"].as_bool().unwrap_or(false) {
            "mandatory"
        } else {
            "relevant"
        };
        let kind = item["kind"].as_str().unwrap_or("guidance");
        let authority = item["authority"].as_str().unwrap_or("-");
        let title = item["title"].as_str().unwrap_or_default();
        let id = item["memory_id"].as_str().unwrap_or("-");
        let rev = item["revision"].as_i64().unwrap_or_default();
        println!("  [{tag}] [{kind}/{authority}] {title} ({id} r{rev})");
        if let Some(snippet) = item["snippet"].as_str().filter(|s| !s.is_empty()) {
            println!("    {snippet}");
        }
        if let Some(conflicts) = item["conflicts"].as_array().filter(|arr| !arr.is_empty()) {
            let refs = conflicts
                .iter()
                .filter_map(|c| {
                    let cid = c["memory_id"].as_str()?;
                    let crev = c["revision"].as_i64()?;
                    Some(format!("{cid} r{crev}"))
                })
                .collect::<Vec<_>>()
                .join(", ");
            if !refs.is_empty() {
                println!("    conflict: {refs}");
            }
        }
    }
    println!();
}

fn print_topics_hit(idx: usize, result: &Value, repo: &str, session: &str) {
    println!(
        "{}. {repo}  {session}  {}",
        idx + 1,
        result["timestamp"].as_str().unwrap_or("-")
    );
    for topic in result["topics"].as_array().into_iter().flatten() {
        let first = &topic["first_turn"];
        let last = &topic["last_turn"];
        let subject = topic["subject"].as_str().unwrap_or_default();
        let ids = &topic["turn_ids"];
        if first == last {
            println!("   Turn {first}  {subject}");
        } else {
            println!("   Turns {first}–{last}  {subject}");
            println!("   Turn IDs in order {ids}");
        }
        println!("   sulion-retrieve turn {session} {}", ids[0]);
    }
}

fn print_transcript_hit(
    idx: usize,
    result: &Value,
    source: &str,
    score: f64,
    repo: &str,
    session: &str,
) {
    let turn = result["turn_id"]
        .as_i64()
        .map(|value| value.to_string())
        .unwrap_or_else(|| "-".to_string());
    println!(
        "{}. {source} score={score:.3} repo={repo} session={session} turn={turn}",
        idx + 1
    );
    if let Some(tool) = result["tool"].as_object() {
        let name = tool.get("name").and_then(Value::as_str).unwrap_or("-");
        let category = tool
            .get("operation_category")
            .and_then(Value::as_str)
            .unwrap_or("-");
        println!("   tool={name} category={category}");
        if let Some(ord) = result["operation_ord"].as_i64() {
            println!("   sulion-retrieve operation {session} {turn} {ord}");
        }
    }
    if let Some(snippet) = result["snippet"].as_str() {
        println!("   {}", snippet);
    }
    print_evidence_operations(result, session, &turn);
    print_evidence_files(result, repo);
    print_episode_turns(result);
    print_related_links(result);
}

fn print_evidence_operations(result: &Value, session: &str, turn: &str) {
    let archived = result["archived"].as_bool().unwrap_or(false)
        || result["evidence"]["archived"].as_bool().unwrap_or(false);
    if archived {
        println!(
            "   archived: raw tool output purged (restore with: sulion archive restore --session {session})"
        );
        return;
    }
    let Some(ops) = result["evidence"]["operations"]
        .as_array()
        .filter(|arr| !arr.is_empty())
    else {
        return;
    };
    let total = result["evidence"]["total_operations"]
        .as_i64()
        .unwrap_or(ops.len() as i64);
    if total > ops.len() as i64 {
        println!(
            "   ops ({}/{total}; sulion-retrieve operation {session} {turn} <ord>):",
            ops.len()
        );
    }
    for op in ops {
        let ord = op["operation_ord"].as_i64().unwrap_or_default();
        let name = op["name"].as_str().unwrap_or("-");
        let status = if let Some(code) = op["exit_code"].as_i64() {
            format!(" [exit {code}]")
        } else if op["is_error"].as_bool().unwrap_or(false) {
            " [error]".to_string()
        } else {
            String::new()
        };
        if let Some(summary) = op["summary"].as_str().filter(|s| !s.is_empty()) {
            println!("   op #{ord} {name}{status} — {summary}");
        } else {
            println!("   op #{ord} {name}{status}");
        }
        if let Some(excerpt) = op["excerpt"].as_str().filter(|s| !s.is_empty()) {
            println!("     > {excerpt}");
        }
    }
}

fn print_evidence_files(result: &Value, fallback_repo: &str) {
    let Some(files) = result["evidence"]["file_touches"].as_array() else {
        return;
    };
    for file in files.iter().take(4) {
        let Some(path) = file["path"].as_str() else {
            continue;
        };
        let change_kind = file["change_kind"]
            .as_str()
            .or_else(|| file["touch_kind"].as_str())
            .unwrap_or("reference");
        let sha = file["commit_sha"].as_str().filter(|s| !s.is_empty());
        match sha {
            Some(sha) => println!("   file: {path} [{change_kind} {sha}]"),
            None => println!("   file: {path} [{change_kind}]"),
        }
        let file_repo = file["repo"].as_str().unwrap_or(fallback_repo);
        if let Some(pointer) = sha.and_then(|s| git_commit_pointer(file_repo, s)) {
            println!("     diff: {pointer}");
        }
    }
}

fn print_plan_hit(idx: usize, result: &Value, repo: &str) {
    let title = result["title"].as_str().unwrap_or_default();
    let summary = result["summary"].as_str().unwrap_or_default();
    let id = result["plan_id"].as_str().unwrap_or_default();
    let status = result["status"].as_str().unwrap_or_default();
    println!("{}. plan {id} [{status}] {title} (repo={repo})", idx + 1);
    if !summary.is_empty() {
        println!("   {summary}");
    }
    if let (Some(phase), Some(phase_title)) =
        (result["phase_id"].as_str(), result["phase_title"].as_str())
    {
        println!("   Matching phase {phase} {phase_title}");
        println!("   sulion-retrieve plan {id} --phase {phase} --history");
    } else {
        println!("   sulion-retrieve plan {id} --history");
    }
    if let (Some(session), Some(turn)) = (
        result["agent_session_uuid"].as_str(),
        result["turn_id"].as_i64(),
    ) {
        let kinds = result["provenance_kinds"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_default();
        if kinds.is_empty() {
            println!("   Matching discussion: sulion-retrieve turn {session} {turn}");
        } else {
            println!("   Matching discussion ({kinds}): sulion-retrieve turn {session} {turn}");
        }
    }
    if let Some(prompt) = result["user_prompt"].as_str().filter(|s| !s.is_empty()) {
        println!("   User: {prompt}");
    }
    if let Some(reply) = result["assistant_response"]
        .as_str()
        .filter(|s| !s.is_empty())
    {
        println!("   Assistant: {reply}");
    }
    if let Some(count) = result["linked_turn_count"].as_i64().filter(|c| *c > 1) {
        println!("   Linked turns: {count} (open all with sulion-retrieve plan {id})");
    }
    if let Some(branches) = result["related_branches"]
        .as_array()
        .filter(|arr| !arr.is_empty())
    {
        let labels = branches
            .iter()
            .filter_map(|b| {
                let bid = b["plan_id"].as_str()?;
                let btitle = b["title"].as_str().unwrap_or_default();
                let bstatus = b["status"].as_str().unwrap_or_default();
                Some(format!("{btitle} [{bstatus}] ({bid})"))
            })
            .collect::<Vec<_>>()
            .join(", ");
        if !labels.is_empty() {
            println!("   Related branches: {labels}");
        }
    }
    print_episode_turns(result);
    print_related_links(result);
}

fn print_episode_turns(result: &Value) {
    let Some(turns) = result["episode_turns"]
        .as_array()
        .filter(|arr| arr.len() > 1)
    else {
        return;
    };
    println!("   Episode turns (chronological):");
    for turn in turns {
        let session = turn["agent_session_uuid"].as_str().unwrap_or("-");
        let tid = turn["turn_id"].as_i64().unwrap_or_default();
        let kinds = turn["provenance_kinds"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_default();
        if kinds.is_empty() {
            println!("     - sulion-retrieve turn {session} {tid}");
        } else {
            println!("     - sulion-retrieve turn {session} {tid} ({kinds})");
        }
        if let Some(prompt) = turn["user_prompt"].as_str().filter(|s| !s.is_empty()) {
            println!("       User: {prompt}");
        }
        if let Some(reply) = turn["assistant_response"]
            .as_str()
            .filter(|s| !s.is_empty())
        {
            println!("       Assistant: {reply}");
        }
    }
}

fn print_related_links(result: &Value) {
    let Some(links) = result["related_links"]
        .as_array()
        .filter(|arr| !arr.is_empty())
    else {
        return;
    };
    for link in links {
        let via = link["via"].as_str().unwrap_or("related");
        let label = link["label"].as_str().unwrap_or_default();
        let locator = if let Some(pid) = link["plan_id"].as_str() {
            format!("sulion-retrieve plan {pid}")
        } else if let (Some(session), Some(turn)) = (
            link["agent_session_uuid"].as_str(),
            link["turn_id"].as_i64(),
        ) {
            format!("sulion-retrieve turn {session} {turn}")
        } else if let Some(session) = link["agent_session_uuid"].as_str() {
            format!("session={session}")
        } else {
            String::new()
        };
        if locator.is_empty() {
            println!("   via {via}: {label}");
        } else {
            println!("   via {via}: {label} ({locator})");
        }
    }
}

pub(super) fn print_file_history(body: &Value, repo: Option<&str>) {
    let Some(items) = body.as_array() else {
        print_json(body);
        return;
    };
    for item in items {
        let timestamp = item["timestamp"].as_str().unwrap_or("-");
        let session = item["agent_session_uuid"].as_str().unwrap_or("-");
        let turn = item["turn_id"].as_i64().unwrap_or_default();
        let kind = item["change_kind"]
            .as_str()
            .or_else(|| item["touch_kind"].as_str())
            .unwrap_or("-");
        let sha = item["commit_sha"].as_str().filter(|s| !s.is_empty());
        let preview = item["preview"].as_str().unwrap_or_default();
        match sha {
            Some(sha) => {
                println!("{timestamp} session={session} turn={turn} {kind} commit={sha} {preview}");
                if let Some(pointer) = repo.and_then(|r| git_commit_pointer(r, sha)) {
                    println!("   diff: {pointer}");
                }
            }
            None => println!("{timestamp} session={session} turn={turn} {kind} {preview}"),
        }
    }
}

pub(super) fn print_json(value: &Value) {
    println!(
        "{}",
        serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string())
    );
}

fn is_valid_commit_sha(sha: &str) -> bool {
    (7..=40).contains(&sha.len()) && sha.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_valid_repo_name(repo: &str) -> bool {
    !repo.is_empty()
        && repo != "."
        && repo != ".."
        && repo
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn git_commit_pointer(repo: &str, sha: &str) -> Option<String> {
    git_commit_pointer_in(Path::new("/home/sulion/repos"), repo, sha)
}

fn git_commit_pointer_in(repos_root: &Path, repo: &str, sha: &str) -> Option<String> {
    if !is_valid_repo_name(repo) || !is_valid_commit_sha(sha) {
        return None;
    }
    let repo_dir = repos_root.join(repo);
    if !repo_dir.is_dir() {
        return None;
    }
    let ok = Command::new("git")
        .arg("-C")
        .arg(&repo_dir)
        .args(["cat-file", "-e", &format!("{sha}^{{commit}}")])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .ok()
        .is_some_and(|status| status.success());
    ok.then(|| format!("git -C {} show --stat {sha}", repo_dir.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_commit_shas_and_repo_names_strictly() {
        assert!(is_valid_commit_sha("1a2b3c4"));
        assert!(is_valid_commit_sha(
            "0123456789abcdef0123456789abcdef01234567"
        ));
        assert!(!is_valid_commit_sha("1a2b3c"));
        assert!(!is_valid_commit_sha("1a2b3c4;rm -rf /"));
        assert!(!is_valid_commit_sha("zzzzzzz"));

        assert!(is_valid_repo_name("sulion"));
        assert!(is_valid_repo_name("ahara-nas"));
        assert!(!is_valid_repo_name("../ahara-nas"));
        assert!(!is_valid_repo_name(".."));
        assert!(!is_valid_repo_name(""));
    }

    #[test]
    fn git_commit_pointer_verifies_local_commit_and_omits_missing() {
        let root = tempfile::tempdir().unwrap();
        let repo_dir = root.path().join("demo");
        std::fs::create_dir_all(&repo_dir).unwrap();
        let run = |args: &[&str]| {
            let out = Command::new("git")
                .arg("-C")
                .arg(&repo_dir)
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "{args:?}: {:?}", out);
            String::from_utf8(out.stdout).unwrap().trim().to_string()
        };
        run(&["init"]);
        run(&["config", "user.email", "test@example.com"]);
        run(&["config", "user.name", "Test"]);
        std::fs::write(repo_dir.join("a.txt"), "hello\n").unwrap();
        run(&["add", "a.txt"]);
        run(&["commit", "-m", "initial"]);
        let sha = run(&["rev-parse", "--short", "HEAD"]);

        let pointer = git_commit_pointer_in(root.path(), "demo", &sha);
        assert_eq!(
            pointer,
            Some(format!("git -C {} show --stat {sha}", repo_dir.display()))
        );
        assert_eq!(git_commit_pointer_in(root.path(), "demo", "deadbee"), None);
        assert_eq!(git_commit_pointer_in(root.path(), "missing", &sha), None);
    }
}
