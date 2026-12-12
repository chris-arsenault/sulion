//! Allowlist-enforced discovery, reading, and deliberate writing of native
//! agent harness memory/instruction files (`CLAUDE.md`, `AGENTS.md`,
//! `GEMINI.md`) across global home and repositories, plus Postgres link
//! provenance in `brain_harness_file_links`.

use std::path::{Path, PathBuf};

use anyhow::{bail, Context};
use chrono::{DateTime, Utc};
use ring::digest::{digest, SHA256};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::db::Pool;

const MAX_HARNESS_FILE_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HarnessFileEntry {
    pub id: String,
    pub scope: String, // "global" | "repository"
    pub repo_name: Option<String>,
    pub harness: String, // "claude" | "codex" | "antigravity" | "shared"
    pub relative_path: String,
    pub display_path: String,
    pub exists: bool,
    pub bytes: usize,
    pub sha256: Option<String>,
    pub content: Option<String>,
    pub precedence_rank: i32,
    #[serde(default)]
    pub links: Vec<HarnessFileLinkView>,
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct HarnessFileLinkView {
    pub id: Uuid,
    pub file_path: String,
    pub scope: String,
    pub repo_name: Option<String>,
    pub harness: String,
    pub memory_id: Option<Uuid>,
    pub direction: String,
    pub content_sha256: String,
    pub updated_by: String,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ListHarnessFilesRequest {
    pub repo: Option<String>,
    #[serde(default)]
    pub include_content: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct WriteHarnessFileRequest {
    pub scope: String, // "global" | "repository"
    pub repo_name: Option<String>,
    pub relative_path: String,
    pub content: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct WriteHarnessFileResult {
    pub id: String,
    pub scope: String,
    pub repo_name: Option<String>,
    pub harness: String,
    pub relative_path: String,
    pub display_path: String,
    pub bytes: usize,
    pub sha256: String,
}

const GLOBAL_ALLOWLIST: &[(&str, &str)] = &[
    (".claude/CLAUDE.md", "claude"),
    (".codex/AGENTS.md", "codex"),
    (".gemini/AGENTS.md", "antigravity"),
    (".gemini/GEMINI.md", "antigravity"),
];

const REPO_ALLOWLIST: &[(&str, &str)] = &[
    ("CLAUDE.md", "claude"),
    (".claude/CLAUDE.md", "claude"),
    ("AGENTS.md", "shared"),
    ("GEMINI.md", "antigravity"),
];

pub fn sha256_hex(bytes: &[u8]) -> String {
    let hash = digest(&SHA256, bytes);
    let mut out = String::with_capacity(64);
    for b in hash.as_ref() {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn resolve_allowlisted_path(
    home: &Path,
    repos_root: &Path,
    scope: &str,
    repo_name: Option<&str>,
    relative_path: &str,
) -> anyhow::Result<(PathBuf, &'static str, String, String)> {
    match scope {
        "global" => {
            let Some(&(_, harness)) = GLOBAL_ALLOWLIST
                .iter()
                .find(|(rel, _)| *rel == relative_path)
            else {
                bail!("global harness file `{relative_path}` is not allowlisted");
            };
            let full = home.join(relative_path);
            let display = format!("~/{relative_path}");
            let id = format!("global:{relative_path}");
            Ok((full, harness, display, id))
        }
        "repository" => {
            let repo = repo_name
                .map(str::trim)
                .filter(|r| !r.is_empty() && !r.contains('/') && !r.contains(".."))
                .context("valid repo_name is required for repository harness files")?;
            let Some(&(_, harness)) = REPO_ALLOWLIST.iter().find(|(rel, _)| *rel == relative_path)
            else {
                bail!("repository harness file `{relative_path}` is not allowlisted");
            };
            let repo_dir = repos_root.join(repo);
            if !repo_dir.is_dir() {
                bail!("repository `{repo}` does not exist on this node");
            }
            let full = repo_dir.join(relative_path);
            let display = format!("{repo}/{relative_path}");
            let id = format!("repo:{repo}:{relative_path}");
            Ok((full, harness, display, id))
        }
        other => bail!("invalid harness file scope `{other}`"),
    }
}

/// Discovers native harness instruction files on the development node.
pub fn discover_on_node(
    home: &Path,
    repos_root: &Path,
    req: &ListHarnessFilesRequest,
) -> anyhow::Result<Vec<HarnessFileEntry>> {
    let mut entries = Vec::new();

    for &(rel, harness) in GLOBAL_ALLOWLIST {
        let full = home.join(rel);
        entries.push(read_entry(
            &full,
            "global",
            None,
            harness,
            rel,
            &format!("~/{rel}"),
            &format!("global:{rel}"),
            1,
            req.include_content,
        ));
    }

    let mut repo_names = Vec::new();
    if let Some(repo) = req.repo.as_deref().map(str::trim).filter(|r| !r.is_empty()) {
        if !repo.contains('/') && !repo.contains("..") && repos_root.join(repo).is_dir() {
            repo_names.push(repo.to_owned());
        }
    } else if let Ok(dir) = std::fs::read_dir(repos_root) {
        for item in dir.flatten() {
            if !item.path().is_dir() {
                continue;
            }
            let name = item.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            repo_names.push(name);
        }
        repo_names.sort();
    }

    let explicit_repo = req.repo.is_some();
    for repo in repo_names {
        let repo_dir = repos_root.join(&repo);
        for &(rel, harness) in REPO_ALLOWLIST {
            let full = repo_dir.join(rel);
            let exists = full.is_file();
            // When listing across all repos, show existing files; when a single
            // repo is selected, also show creatable slots so users can add one.
            if !exists && !explicit_repo {
                continue;
            }
            entries.push(read_entry(
                &full,
                "repository",
                Some(&repo),
                harness,
                rel,
                &format!("{repo}/{rel}"),
                &format!("repo:{repo}:{rel}"),
                2,
                req.include_content,
            ));
        }
    }

    Ok(entries)
}

#[allow(clippy::too_many_arguments)]
fn read_entry(
    full: &Path,
    scope: &str,
    repo_name: Option<&str>,
    harness: &str,
    relative_path: &str,
    display_path: &str,
    id: &str,
    precedence_rank: i32,
    include_content: bool,
) -> HarnessFileEntry {
    match std::fs::read(full) {
        Ok(bytes) => {
            let len = bytes.len();
            let sha = sha256_hex(&bytes);
            let content = if include_content && len <= MAX_HARNESS_FILE_BYTES {
                Some(String::from_utf8_lossy(&bytes).into_owned())
            } else {
                None
            };
            HarnessFileEntry {
                id: id.to_owned(),
                scope: scope.to_owned(),
                repo_name: repo_name.map(str::to_owned),
                harness: harness.to_owned(),
                relative_path: relative_path.to_owned(),
                display_path: display_path.to_owned(),
                exists: true,
                bytes: len,
                sha256: Some(sha),
                content,
                precedence_rank,
                links: Vec::new(),
            }
        }
        Err(_) => HarnessFileEntry {
            id: id.to_owned(),
            scope: scope.to_owned(),
            repo_name: repo_name.map(str::to_owned),
            harness: harness.to_owned(),
            relative_path: relative_path.to_owned(),
            display_path: display_path.to_owned(),
            exists: false,
            bytes: 0,
            sha256: None,
            content: if include_content {
                Some(String::new())
            } else {
                None
            },
            precedence_rank,
            links: Vec::new(),
        },
    }
}

/// Writes an allowlisted harness memory file atomically on the dev node.
pub fn write_on_node(
    home: &Path,
    repos_root: &Path,
    req: &WriteHarnessFileRequest,
) -> anyhow::Result<WriteHarnessFileResult> {
    anyhow::ensure!(
        req.content.len() <= MAX_HARNESS_FILE_BYTES,
        "harness instruction file exceeds {} byte limit",
        MAX_HARNESS_FILE_BYTES
    );
    let (full, harness, display_path, id) = resolve_allowlisted_path(
        home,
        repos_root,
        &req.scope,
        req.repo_name.as_deref(),
        &req.relative_path,
    )?;
    if let Some(parent) = full.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("create directory {}", parent.display()))?;
    }
    let tmp = full.with_extension("sulion.tmp");
    std::fs::write(&tmp, req.content.as_bytes())
        .with_context(|| format!("write temporary file {}", tmp.display()))?;
    std::fs::rename(&tmp, &full)
        .with_context(|| format!("install harness file {}", full.display()))?;
    let sha256 = sha256_hex(req.content.as_bytes());
    Ok(WriteHarnessFileResult {
        id,
        scope: req.scope.clone(),
        repo_name: req.repo_name.clone(),
        harness: harness.to_owned(),
        relative_path: req.relative_path.clone(),
        display_path,
        bytes: req.content.len(),
        sha256,
    })
}

pub async fn attach_links(pool: &Pool, entries: &mut [HarnessFileEntry]) -> anyhow::Result<()> {
    let links: Vec<HarnessFileLinkView> = sqlx::query_as(
        "SELECT id, file_path, scope, repo_name, harness, memory_id,
                direction, content_sha256, updated_by, updated_at
           FROM brain_harness_file_links
          ORDER BY updated_at DESC
          LIMIT 500",
    )
    .fetch_all(pool)
    .await?;

    for entry in entries {
        entry.links = links
            .iter()
            .filter(|l| l.file_path == entry.id)
            .cloned()
            .collect();
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn record_link(
    pool: &Pool,
    file_id: &str,
    scope: &str,
    repo_name: Option<&str>,
    harness: &str,
    memory_id: Option<Uuid>,
    direction: &str,
    content_sha256: &str,
    actor: &str,
) -> anyhow::Result<HarnessFileLinkView> {
    let id = Uuid::new_v4();
    let row: HarnessFileLinkView = sqlx::query_as(
        "INSERT INTO brain_harness_file_links (
             id, file_path, scope, repo_name, harness, memory_id,
             direction, content_sha256, updated_by
         )
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
         RETURNING id, file_path, scope, repo_name, harness, memory_id,
                   direction, content_sha256, updated_by, updated_at",
    )
    .bind(id)
    .bind(file_id)
    .bind(scope)
    .bind(repo_name)
    .bind(harness)
    .bind(memory_id)
    .bind(direction)
    .bind(content_sha256)
    .bind(actor)
    .fetch_one(pool)
    .await?;
    Ok(row)
}
