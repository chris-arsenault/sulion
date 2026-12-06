use std::ffi::OsString;
use std::process::{Command, ExitStatus, Stdio};

use anyhow::{ensure, Context};
use serde_json::{json, Value};

use super::{CiState, RunsFor};

const USAGE: &str = "sulion ci [REVISION] [--jobs] [--log JOB_ID]";

#[derive(Debug, thiserror::Error)]
#[error("command exited with {0}")]
struct CommandFailed(ExitStatus);

fn github_repo_from_run_url(url: &str) -> Option<String> {
    let rest = url.strip_prefix(super::GITHUB_WEB_BASE)?;
    let mut parts = rest.split('/');
    let owner = parts.next().filter(|s| !s.is_empty())?;
    let repo = parts.next().filter(|s| !s.is_empty())?;
    Some(format!("{owner}/{repo}"))
}

fn gh() -> Command {
    let broker = std::env::var_os("SULION_PTY_ID").is_some()
        || std::env::var_os("PATH").is_some_and(|path| {
            std::env::split_paths(&path).any(|p| p.join("with-cred").is_file())
        });
    if broker {
        let mut command = Command::new("with-cred");
        command.args(["--", "gh"]);
        command
    } else {
        Command::new("gh")
    }
}

fn output(command: &mut Command) -> anyhow::Result<Vec<u8>> {
    let output = command
        .stderr(Stdio::inherit())
        .output()
        .context("run CI lookup command")?;
    if !output.status.success() {
        return Err(CommandFailed(output.status).into());
    }
    Ok(output.stdout)
}

fn inspect(args: &[OsString]) -> anyhow::Result<()> {
    let mut revision = None;
    let mut job = None;
    let mut include_jobs = false;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let arg = arg.to_str().context("expected a UTF-8 argument")?;
        match arg {
            "-h" | "--help" => {
                println!("{USAGE}");
                return Ok(());
            }
            "--jobs" => include_jobs = true,
            "--log" if job.is_none() => {
                job = Some(
                    args.next()
                        .and_then(|s| s.to_str())
                        .context(USAGE)?
                        .parse::<u64>()?,
                );
            }
            rev if !rev.starts_with('-') && revision.is_none() => revision = Some(rev),
            _ => anyhow::bail!("{USAGE}"),
        }
    }
    let rev = format!("{}^{{commit}}", revision.unwrap_or("HEAD"));
    let bytes =
        output(Command::new("git").args(["rev-parse", "--verify", "--end-of-options", &rev]))?;
    let sha = std::str::from_utf8(&bytes)?.trim();
    let mut runs = Vec::new();
    for page in 1..=10 {
        let query = RunsFor::Commit { sha, page };
        let bytes = output(gh().args([
            "api",
            "--hostname",
            "github.com",
            &query.endpoint("{owner}/{repo}"),
        ]))?;
        let batch = query.decode(&bytes)?;
        let more = batch.len() == 100;
        for run in batch {
            let mut row = json!({"databaseId":run.id,"headSha":run.head_sha,"name":run.name,"status":run.status,
                                 "conclusion":run.conclusion.as_deref().unwrap_or(""),"url":run.html_url});
            if include_jobs
                || job.is_some()
                || CiState::from_run(&run.status, run.conclusion.as_deref()) == CiState::Failed
            {
                let mut view = gh();
                view.args(["run", "view", &run.id.to_string(), "--json", "headSha,jobs"]);
                let repo_slug = github_repo_from_run_url(&run.html_url);
                if let Some(repo) = repo_slug.as_deref() {
                    view.args(["--repo", repo]);
                }
                let bytes = output(&mut view)?;
                let detail: Value = serde_json::from_slice(&bytes)?;
                ensure!(
                    detail["headSha"] == sha,
                    "run revision changed during lookup"
                );
                let jobs = detail["jobs"].as_array().context("missing job list")?;
                if let Some(job) =
                    job.filter(|id| jobs.iter().any(|j| j["databaseId"].as_u64() == Some(*id)))
                {
                    let mut log_cmd = gh();
                    log_cmd.args(["run", "view", "--job", &job.to_string(), "--log"]);
                    if let Some(repo) = repo_slug.as_deref() {
                        log_cmd.args(["--repo", repo]);
                    }
                    let status = log_cmd.status()?;
                    if !status.success() {
                        return Err(CommandFailed(status).into());
                    }
                    return Ok(());
                }
                row["jobs"] = detail["jobs"].clone();
            }
            runs.push(row);
        }
        if !more {
            break;
        }
    }
    if let Some(id) = job {
        anyhow::bail!("job {id} was not found among the retrieved runs for {sha}");
    }
    println!(
        "{}",
        serde_json::to_string_pretty(
            &json!({"commit":sha,"runs":runs,"possibly_truncated":runs.len()==1000})
        )?
    );
    Ok(())
}

pub fn run(args: &[OsString]) -> anyhow::Result<i32> {
    match inspect(args) {
        Ok(()) => Ok(0),
        Err(error) => {
            eprintln!("sulion ci: {error:#}");
            Ok(error
                .downcast_ref::<CommandFailed>()
                .and_then(|e| e.0.code())
                .unwrap_or(1))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_repo_slug_from_github_run_url() {
        assert_eq!(
            github_repo_from_run_url("https://github.com/owner/repo/actions/runs/12345"),
            Some("owner/repo".to_string())
        );
        assert_eq!(
            github_repo_from_run_url("https://example.com/owner/repo/actions/runs/1"),
            None
        );
    }
}
