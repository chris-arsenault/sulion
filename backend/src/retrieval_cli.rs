use std::ffi::OsString;

use anyhow::{anyhow, Context};
use reqwest::header::HeaderMap;
use serde_json::{json, Value};
use url::Url;

use crate::cli_http::{
    agent_session_id, bearer_headers, build_url, env_optional, env_required, infer_repo,
    insert_header,
};

pub async fn run(args: &[OsString]) -> anyhow::Result<i32> {
    let mut args = args
        .iter()
        .map(|arg| {
            arg.to_str()
                .map(str::to_string)
                .ok_or_else(|| anyhow!("retrieve arguments must be valid UTF-8"))
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    match crate::tenant::take_scope(&mut args)? {
        Some(scope) => crate::tenant::SCOPE.scope(scope, run_scoped(args)).await,
        None => run_scoped(args).await,
    }
}
async fn run_scoped(args: Vec<String>) -> anyhow::Result<i32> {
    let (leading_options, args) = split_leading_options(args)?;
    let Some(command) = args.first().map(String::as_str) else {
        print_usage();
        return Ok(64);
    };
    if matches!(command, "-h" | "--help" | "help") {
        print_usage();
        return Ok(0);
    }
    let command_args = leading_options
        .iter()
        .chain(args[1..].iter())
        .cloned()
        .collect::<Vec<_>>();
    let env = RetrievalCliEnv::from_env()?;
    // Trusts the pinned control certificate in addition to public roots.
    let client = crate::node_protocol::tls::control_http_client();
    match command {
        "search" => search(&client, &env, &command_args).await,
        "context" => get_json(&client, &env, "/v1/context", &[], wants_json(&command_args)).await,
        "sessions" => {
            let options = parse_options(&command_args)?;
            if !options.positionals.is_empty() {
                let mut args = command_args;
                args.extend(["--include".to_owned(), "topics".to_owned()]);
                return search(&client, &env, &args).await;
            }
            get_json(
                &client,
                &env,
                "/v1/sessions",
                &options.query_pairs,
                options.json,
            )
            .await
        }
        "facets" => {
            let options = parse_options(&command_args)?;
            get_json(
                &client,
                &env,
                "/v1/facets",
                &options.query_pairs,
                options.json,
            )
            .await
        }
        "file-history" => file_history(&client, &env, &command_args).await,
        "turn" => turn(&client, &env, &command_args).await,
        "operation" => operation(&client, &env, &command_args).await,
        "plan" => plan(&client, &env, &command_args).await,
        "reindex" => reindex(&client, &env, &command_args).await,
        "reset" => reset(&client, &env, &command_args).await,
        "index-status" => {
            get_json(
                &client,
                &env,
                "/v1/index/status",
                &[],
                wants_json(&command_args),
            )
            .await
        }
        other => Err(anyhow!("unknown retrieve command: {other}")),
    }
}

#[derive(Debug, Clone)]
struct RetrievalCliEnv {
    base_url: String,
    token: String,
    repo: Option<String>,
    cwd: Option<String>,
    pty_id: Option<String>,
    workspace_id: Option<String>,
    agent_session_id: Option<String>,
}

impl RetrievalCliEnv {
    fn from_env() -> anyhow::Result<Self> {
        let cwd = std::env::current_dir()
            .ok()
            .map(|path| path.to_string_lossy().into_owned());
        Ok(Self {
            base_url: env_required("SULION_RETRIEVAL_URL")?,
            token: env_required("SULION_RETRIEVAL_TOKEN")?,
            repo: env_optional("SULION_REPO_NAME").or_else(|| cwd.as_deref().and_then(infer_repo)),
            cwd,
            pty_id: env_optional("SULION_PTY_ID"),
            workspace_id: env_optional("SULION_WORKSPACE_ID"),
            agent_session_id: agent_session_id(),
        })
    }

    fn headers(&self) -> anyhow::Result<HeaderMap> {
        let mut headers = bearer_headers(&self.token, "invalid retrieval token header")?;
        insert_header(&mut headers, "x-sulion-repo", self.repo.as_deref())?;
        insert_header(&mut headers, "x-sulion-cwd", self.cwd.as_deref())?;
        insert_header(
            &mut headers,
            crate::tenant::HEADER,
            crate::tenant::selected().as_deref(),
        )?;
        insert_header(&mut headers, "x-sulion-pty-id", self.pty_id.as_deref())?;
        insert_header(
            &mut headers,
            "x-sulion-workspace-id",
            self.workspace_id.as_deref(),
        )?;
        insert_header(
            &mut headers,
            "x-sulion-agent-session-id",
            self.agent_session_id.as_deref(),
        )?;
        Ok(headers)
    }

    fn url(&self, path: &str, pairs: &[(&str, String)]) -> anyhow::Result<Url> {
        build_url(&self.base_url, path, pairs, "invalid SULION_RETRIEVAL_URL")
    }
}

async fn search(
    client: &reqwest::Client,
    env: &RetrievalCliEnv,
    args: &[String],
) -> anyhow::Result<i32> {
    let options = parse_options(args)?;
    let q = options.positionals.join(" ");
    if q.trim().is_empty() {
        return Err(anyhow!(
            "usage: sulion retrieve search <query> [--include assistant|tools] [--include-low-value]"
        ));
    }
    let mut pairs = options.query_pairs;
    pairs.push(("q", q));
    let body = request_json(client, env, "GET", "/v1/search", &pairs, None).await?;
    if options.json {
        print_json(&body);
    } else {
        print_search(&body);
    }
    Ok(0)
}

async fn file_history(
    client: &reqwest::Client,
    env: &RetrievalCliEnv,
    args: &[String],
) -> anyhow::Result<i32> {
    let mut options = parse_options(args)?;
    let Some(path) = options.positionals.first().cloned() else {
        return Err(anyhow!(
            "usage: sulion retrieve file-history <repo/path> [--repo repo]"
        ));
    };
    if !options.query_pairs.iter().any(|(key, _)| *key == "repo") {
        if let Some(repo) = env.repo.clone() {
            options.query_pairs.push(("repo", repo));
        }
    }
    options.query_pairs.push(("path", path));
    let body = request_json(
        client,
        env,
        "GET",
        "/v1/files/history",
        &options.query_pairs,
        None,
    )
    .await?;
    if options.json {
        print_json(&body);
    } else {
        print_file_history(&body);
    }
    Ok(0)
}

async fn turn(
    client: &reqwest::Client,
    env: &RetrievalCliEnv,
    args: &[String],
) -> anyhow::Result<i32> {
    let mut options = parse_options(args)?;
    if options.positionals.len() != 2 {
        return Err(anyhow!(
            "usage: sulion retrieve turn <agent_session_uuid> <turn_id>"
        ));
    }
    options
        .query_pairs
        .push(("agent_session_uuid", options.positionals[0].clone()));
    options
        .query_pairs
        .push(("turn_id", options.positionals[1].clone()));
    let body = request_json(client, env, "GET", "/v1/turns", &options.query_pairs, None).await?;
    if options.json {
        print_json(&body);
    } else {
        println!("{}", body["markdown"].as_str().unwrap_or_default());
        if let Some(operations) = body["evidence"]["operations"]
            .as_array()
            .filter(|ops| !ops.is_empty())
        {
            println!(
                "Retained operations (open with sulion-retrieve operation {} {} <number>):",
                options.positionals[0], options.positionals[1]
            );
            for op in operations {
                if let (Some(number), Some(name)) =
                    (op["operation_ord"].as_i64(), op["name"].as_str())
                {
                    let err = if op["is_error"].as_bool().unwrap_or(false) {
                        " [error]"
                    } else {
                        ""
                    };
                    if let Some(summary) = op["summary"].as_str().filter(|s| !s.is_empty()) {
                        println!("  {number} {name}{err} — {summary}");
                    } else {
                        println!("  {number} {name}{err}");
                    }
                }
            }
        }
    }
    Ok(0)
}

async fn operation(
    client: &reqwest::Client,
    env: &RetrievalCliEnv,
    args: &[String],
) -> anyhow::Result<i32> {
    let options = parse_options(args)?;
    let [session, turn, ord] = options.positionals.as_slice() else {
        return Err(anyhow!(
            "usage: sulion-retrieve operation <session> <turn> <number>"
        ));
    };
    let pairs = [
        ("agent_session_uuid", session.clone()),
        ("turn_id", turn.clone()),
        ("operation_ord", ord.clone()),
    ];
    let result = request_json(client, env, "GET", "/v1/operations", &pairs, None).await?;
    if options.json {
        print_json(&result);
    } else {
        match result["status"].as_str() {
            Some("archived") => {
                println!("Archived detail. Restore session {session} to open its operations.")
            }
            Some("pending") => println!("The operation is still pending."),
            Some("retained") => {
                if let Some(content) = result["content"].as_str() {
                    println!("{content}");
                }
                if !result["payload"].is_null() {
                    print_json(&result["payload"]);
                }
            }
            _ => println!("The operation has no retained output."),
        }
    }
    Ok(0)
}

async fn plan(
    client: &reqwest::Client,
    env: &RetrievalCliEnv,
    args: &[String],
) -> anyhow::Result<i32> {
    let mut options = parse_options(args)?;
    let [plan_id] = options.positionals.as_slice() else {
        return Err(anyhow!(
            "usage: sulion retrieve plan <plan_uuid> [--phase uuid] [--history] [--json]"
        ));
    };
    options.query_pairs.push(("plan_id", plan_id.clone()));
    let body = request_json(client, env, "GET", "/v1/plans", &options.query_pairs, None).await?;
    if options.json {
        print_json(&body);
    } else {
        crate::plan_cli::print_plan_data(&body["plan"], true);
        if let Some(turns) = body["turns"].as_array().filter(|turns| !turns.is_empty()) {
            println!("Source turns");
            for turn in turns {
                let session = turn["agent_session_uuid"].as_str().unwrap_or_default();
                let id = turn["turn_id"].as_i64().unwrap_or_default();
                let phase = turn["phase_id"].as_str().unwrap_or("plan");
                let kinds = turn["kinds"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", ");
                let preview = turn["preview"].as_str().unwrap_or_default();
                let events = &turn["event_ids"];
                println!("  {session} {id} [{phase}] ({kinds}) {preview}");
                if events.as_array().is_some_and(|ids| !ids.is_empty()) {
                    println!("    Audit events {events}");
                }
            }
        }
        if let Some(history) = body.get("history") {
            println!("Audit history");
            print_json(history);
        }
    }
    Ok(0)
}

async fn reindex(
    client: &reqwest::Client,
    env: &RetrievalCliEnv,
    args: &[String],
) -> anyhow::Result<i32> {
    let options = parse_options(args)?;
    let mut body = serde_json::Map::new();
    for (key, value) in &options.query_pairs {
        match *key {
            "repo" => {
                body.insert("repo".to_string(), json!(value));
            }
            "agent_session_uuid" => {
                body.insert("agent_session_uuid".to_string(), json!(value));
            }
            _ => {}
        }
    }
    if !body.contains_key("repo") {
        if let Some(repo) = env.repo.clone() {
            body.insert("repo".to_string(), json!(repo));
        }
    }
    let response = request_json(
        client,
        env,
        "POST",
        "/v1/reindex",
        &[],
        Some(Value::Object(body)),
    )
    .await?;
    print_json(&response);
    Ok(0)
}

async fn reset(
    client: &reqwest::Client,
    env: &RetrievalCliEnv,
    args: &[String],
) -> anyhow::Result<i32> {
    let options = parse_options(args)?;
    let mut confirm = false;
    let mut body = serde_json::Map::new();
    for (key, value) in &options.query_pairs {
        match *key {
            "confirm" => confirm = value != "false",
            "reschedule" => {
                body.insert("reschedule".to_string(), json!(value != "false"));
            }
            _ => {}
        }
    }
    if !confirm {
        return Err(anyhow!(
            "refusing to reset the semantic index without --confirm \
             (this drops all embeddings and triggers a full rebuild)"
        ));
    }
    body.insert("confirm".to_string(), json!(true));
    let response = request_json(
        client,
        env,
        "POST",
        "/v1/index/reset",
        &[],
        Some(Value::Object(body)),
    )
    .await?;
    print_json(&response);
    Ok(0)
}

async fn get_json(
    client: &reqwest::Client,
    env: &RetrievalCliEnv,
    path: &str,
    pairs: &[(&str, String)],
    _json_output: bool,
) -> anyhow::Result<i32> {
    let body = request_json(client, env, "GET", path, pairs, None).await?;
    print_json(&body);
    Ok(0)
}

async fn request_json(
    client: &reqwest::Client,
    env: &RetrievalCliEnv,
    method: &str,
    path: &str,
    pairs: &[(&str, String)],
    body: Option<Value>,
) -> anyhow::Result<Value> {
    let url = env.url(path, pairs)?;
    let request = match method {
        "GET" => client.get(url),
        "POST" => client.post(url),
        _ => return Err(anyhow!("unsupported method: {method}")),
    }
    .headers(env.headers()?);
    let request = if let Some(body) = body {
        request.json(&body)
    } else {
        request
    };
    let response = request.send().await.context("retrieval request failed")?;
    let status = response.status();
    let text = response.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(anyhow!("retrieval request failed ({status}): {text}"));
    }
    serde_json::from_str(&text).context("retrieval response was not JSON")
}

#[derive(Debug, Default, PartialEq, Eq)]
struct CliOptions {
    json: bool,
    positionals: Vec<String>,
    query_pairs: Vec<(&'static str, String)>,
}

fn parse_options(args: &[String]) -> anyhow::Result<CliOptions> {
    let mut out = CliOptions::default();
    let mut idx = 0;
    while idx < args.len() {
        let arg = &args[idx];
        match arg.as_str() {
            "--json" => out.json = true,
            "--errors-only" => out.query_pairs.push(("errors_only", "true".to_string())),
            "--history" => out.query_pairs.push(("history", "true".to_string())),
            "--all" => out.query_pairs.push(("scope", "all".to_string())),
            "--tools" => out.query_pairs.push(("include", "tools".to_string())),
            "--include-low-value" => out
                .query_pairs
                .push(("include_low_value", "true".to_string())),
            "--confirm" => out.query_pairs.push(("confirm", "true".to_string())),
            "--no-reschedule" => out.query_pairs.push(("reschedule", "false".to_string())),
            "--repo" => push_value(args, &mut idx, &mut out, "repo")?,
            "--phase" => push_value(args, &mut idx, &mut out, "phase_id")?,
            "--scope" => push_value(args, &mut idx, &mut out, "scope")?,
            "--session" | "--agent-session" | "--agent-session-uuid" => {
                push_value(args, &mut idx, &mut out, "agent_session_uuid")?
            }
            "--include" => push_value(args, &mut idx, &mut out, "include")?,
            "--mode" | "--search-mode" => push_value(args, &mut idx, &mut out, "search_mode")?,
            "--offset" => push_value(args, &mut idx, &mut out, "offset")?,
            "--limit" => push_value(args, &mut idx, &mut out, "limit")?,
            "--file" | "--path" => push_value(args, &mut idx, &mut out, "file_path")?,
            "--tool-category" => push_value(args, &mut idx, &mut out, "tool_category")?,
            "--tool-name" => push_value(args, &mut idx, &mut out, "tool_name")?,
            "--agent" => push_value(args, &mut idx, &mut out, "agent")?,
            "--model" => push_value(args, &mut idx, &mut out, "model")?,
            "--since" => push_value(args, &mut idx, &mut out, "since")?,
            "--until" => push_value(args, &mut idx, &mut out, "until")?,
            "-h" | "--help" => {
                print_usage();
                std::process::exit(0);
            }
            value if value.starts_with("--") => return Err(anyhow!("unknown option: {value}")),
            value => out.positionals.push(value.to_string()),
        }
        idx += 1;
    }
    Ok(out)
}

fn split_leading_options(args: Vec<String>) -> anyhow::Result<(Vec<String>, Vec<String>)> {
    let mut leading = Vec::new();
    let mut rest = Vec::new();
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        if option_takes_value(&arg) {
            leading.push(arg.clone());
            let value = iter
                .next()
                .ok_or_else(|| anyhow!("{} requires a value", arg))?;
            leading.push(value);
        } else if is_flag_option(&arg) {
            leading.push(arg);
        } else if arg.starts_with("--") {
            return Err(anyhow!("unknown option: {arg}"));
        } else {
            rest.push(arg);
            rest.extend(iter);
            break;
        }
    }
    Ok((leading, rest))
}

fn option_takes_value(value: &str) -> bool {
    matches!(
        value,
        "--repo"
            | "--phase"
            | "--scope"
            | "--session"
            | "--agent-session"
            | "--agent-session-uuid"
            | "--include"
            | "--mode"
            | "--search-mode"
            | "--offset"
            | "--limit"
            | "--file"
            | "--path"
            | "--tool-category"
            | "--tool-name"
            | "--agent"
            | "--model"
            | "--since"
            | "--until"
    )
}

fn is_flag_option(value: &str) -> bool {
    matches!(
        value,
        "--json"
            | "--history"
            | "--errors-only"
            | "--all"
            | "--tools"
            | "--include-low-value"
            | "--confirm"
            | "--no-reschedule"
    )
}

fn push_value(
    args: &[String],
    idx: &mut usize,
    options: &mut CliOptions,
    key: &'static str,
) -> anyhow::Result<()> {
    *idx += 1;
    let value = args
        .get(*idx)
        .ok_or_else(|| anyhow!("--{key} requires a value"))?;
    options.query_pairs.push((key, value.clone()));
    Ok(())
}

fn wants_json(args: &[String]) -> bool {
    args.iter().any(|arg| arg == "--json")
}

fn print_search(body: &Value) {
    if let Some(warnings) = body["warnings"].as_array() {
        for warning in warnings.iter().filter_map(Value::as_str) {
            eprintln!("warning: {warning}");
        }
    }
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
                println!("   Matching discussion: sulion-retrieve turn {session} {turn}");
            }
            continue;
        }
        let session = result["agent_session_uuid"].as_str().unwrap_or("-");
        if source == "session_topics" {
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
            continue;
        }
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
        if let Some(files) = result["evidence"]["file_touches"].as_array() {
            for file in files.iter().take(4) {
                if let Some(path) = file["path"].as_str() {
                    println!("   file: {path}");
                }
            }
        }
    }
    if let Some(offset) = body["next_offset"].as_i64() {
        println!("More matching sessions available with --offset {offset}");
    }
}

fn print_file_history(body: &Value) {
    let Some(items) = body.as_array() else {
        print_json(body);
        return;
    };
    for item in items {
        let timestamp = item["timestamp"].as_str().unwrap_or("-");
        let session = item["agent_session_uuid"].as_str().unwrap_or("-");
        let turn = item["turn_id"].as_i64().unwrap_or_default();
        let kind = item["touch_kind"].as_str().unwrap_or("-");
        let preview = item["preview"].as_str().unwrap_or_default();
        println!("{timestamp} session={session} turn={turn} {kind} {preview}");
    }
}

fn print_json(value: &Value) {
    println!(
        "{}",
        serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string())
    );
}

fn print_usage() {
    eprintln!(
        "Use --tenant NAME or --all-tenants to override the current session tenant.\nusage:
  sulion retrieve search <query> [--mode hybrid|lexical|semantic] [--include assistant|user|user-only|tools|topics] [--include-low-value] [--repo repo] [--limit n]
  sulion retrieve file-history <repo/path> [--repo repo]
  sulion retrieve turn <agent_session_uuid> <turn_id>
  sulion retrieve operation <agent_session_uuid> <turn_id> <operation_ord>
  sulion retrieve plan <plan_uuid> [--phase uuid] [--history]
  sulion retrieve sessions [topic query] [--repo repo | --scope all] [--mode hybrid|lexical|semantic] [--limit n] [--offset n]
  sulion retrieve facets [--repo repo]
  sulion retrieve index-status
  sulion retrieve reindex [--repo repo]
  sulion retrieve reset --confirm [--no-reschedule]

options: --json --scope repo|session|all --session uuid --tool-category category --tool-name name --file path --errors-only --include-low-value"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_search_options_and_positionals() {
        let args = vec![
            "retrieval".to_string(),
            "api".to_string(),
            "--include".to_string(),
            "tools".to_string(),
            "--limit".to_string(),
            "3".to_string(),
            "--include-low-value".to_string(),
            "--json".to_string(),
        ];
        let parsed = parse_options(&args).unwrap();
        assert!(parsed.json);
        assert_eq!(parsed.positionals, vec!["retrieval", "api"]);
        assert!(parsed
            .query_pairs
            .contains(&("include", "tools".to_string())));
        assert!(parsed.query_pairs.contains(&("limit", "3".to_string())));
        assert!(parsed
            .query_pairs
            .contains(&("include_low_value", "true".to_string())));
    }

    #[test]
    fn forwards_leading_options_to_command_args() {
        let (leading, rest) = split_leading_options(vec![
            "--json".to_string(),
            "--repo".to_string(),
            "sulion".to_string(),
            "search".to_string(),
            "code-intel".to_string(),
        ])
        .unwrap();

        assert_eq!(
            leading,
            vec![
                "--json".to_string(),
                "--repo".to_string(),
                "sulion".to_string()
            ]
        );
        assert_eq!(rest, vec!["search".to_string(), "code-intel".to_string()]);
    }

    #[test]
    fn infers_repo_from_workspace_path() {
        assert_eq!(
            infer_repo("/home/sulion/workspaces/sulion/abc"),
            Some("sulion".to_string())
        );
    }

    #[test]
    fn appends_request_path_below_configured_base_path() {
        let env = RetrievalCliEnv {
            base_url: "https://192.168.66.3:30081/retrieval".to_string(),
            token: "token".to_string(),
            repo: None,
            cwd: None,
            pty_id: None,
            workspace_id: None,
            agent_session_id: None,
        };
        let url = env
            .url("/v1/search", &[("q", "node migration".to_string())])
            .unwrap();
        assert_eq!(
            url.as_str(),
            "https://192.168.66.3:30081/retrieval/v1/search?q=node+migration"
        );

        let direct = RetrievalCliEnv {
            base_url: "http://sulion-retrieval:8083".to_string(),
            ..env
        };
        assert_eq!(
            direct.url("/v1/index/status", &[]).unwrap().path(),
            "/v1/index/status"
        );
    }
}
