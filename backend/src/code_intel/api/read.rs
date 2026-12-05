use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::http::HeaderMap;
use axum::Json;
use serde_json::{json, Value};

use super::model::Budget;
use super::{resolve_existing_target, CodeIntelError, SCHEMA_VERSION};
use crate::code_intel::parser::{source_file_candidate_in_root, SourceParser, SourceWalkOptions};
use crate::code_intel::shape::{self, Block, SourceLine};
use crate::code_intel::symbols::{extract_symbols, ExtractedSymbol};
use crate::code_intel::CodeIntelState;

pub(super) struct SourceFile {
    root: PathBuf,
    path: PathBuf,
}

impl SourceFile {
    pub(super) async fn resolve(root: &Path, path: &Path) -> Result<Self, CodeIntelError> {
        let root = tokio::fs::canonicalize(root).await?;
        let path = tokio::fs::canonicalize(path).await?;
        if !path.starts_with(&root) {
            return Err(CodeIntelError::bad_request(
                "source path leaves the workspace",
            ));
        }
        Ok(Self { root, path })
    }
    pub(super) async fn read(&self) -> Result<String, CodeIntelError> {
        if !tokio::fs::metadata(&self.path).await?.is_file() {
            return Err(CodeIntelError::bad_request("expected a source file"));
        }
        Ok(tokio::fs::read_to_string(&self.path).await?)
    }
}

pub(super) async fn file_selection(
    state: Arc<CodeIntelState>,
    headers: HeaderMap,
    cwd: Option<&str>,
    file: &str,
    selection: Option<String>,
    budget: Budget,
) -> Result<Json<Value>, CodeIntelError> {
    let target = resolve_existing_target(&state.config.allowed_roots, &headers, cwd, Some(file))?;
    let file = SourceFile::resolve(&target.root.path, &target.target_path).await?;
    let result = tokio::task::spawn_blocking(move || {
        let relative = file
            .path
            .strip_prefix(&file.root)
            .expect("source path checked at open");
        let candidate =
            source_file_candidate_in_root(&file.root, &file.path, &SourceWalkOptions::default())?
                .ok_or_else(|| CodeIntelError::bad_request("expected a supported source file"))?;
        let text = std::fs::read_to_string(&file.path)?;
        let parsed = SourceParser::default().parse(candidate.language, &text)?;
        let symbols = extract_symbols(&parsed, &text, &file.root, &relative.to_string_lossy());
        let blocks = shape::blocks(&parsed, &text);
        let selected = select_lines(
            &text,
            &symbols,
            &blocks,
            selection.as_deref(),
            budget.pack_excerpt_lines() as usize,
        )?;
        Ok::<_, CodeIntelError>(json!({
            "schema_version": SCHEMA_VERSION, "command": "pack", "path": relative, "root":{"path":file.root},
            "snapshot": crate::code_intel::indexer::hash_bytes(text.as_bytes()),
            "parse_status": parsed.status.as_db_str(), "lines": selected.lines, "omitted": selected.omitted, "truncated": selected.truncated
        }))
    })
    .await
    .map_err(anyhow::Error::from)??;
    Ok(Json(result))
}

struct Selection<'a> {
    lines: Vec<SourceLine<'a>>,
    omitted: Vec<[usize; 2]>,
    truncated: bool,
}

fn select_lines<'a>(
    source: &'a str,
    symbols: &[ExtractedSymbol],
    blocks: &[Block],
    selection: Option<&str>,
    limit: usize,
) -> Result<Selection<'a>, CodeIntelError> {
    let lines: Vec<_> = source.lines().collect();
    let mut selected = vec![selection.is_none(); lines.len()];
    let overview = |start, end| {
        let rows = shape::summarize(&lines, start, end, limit, blocks);
        let omitted = shape::omissions(&rows, start, end);
        Selection {
            lines: rows,
            truncated: !omitted.is_empty(),
            omitted,
        }
    };
    let line_number = |s: &str| {
        s.parse::<usize>()
            .ok()
            .filter(|n| (1..=lines.len()).contains(n))
            .ok_or_else(|| CodeIntelError::bad_request(format!("line {s} outside the file")))
    };
    match selection {
        Some(value) if value.starts_with("block=") => {
            let line = line_number(&value["block=".len()..])?;
            let bounds = shape::enclosing(blocks, symbols, &lines, line)
                .map(|b| (b.start, b.end))
                .ok_or_else(|| CodeIntelError::bad_request("no enclosing block"))?;
            return Ok(overview(bounds.0, bounds.1));
        }
        Some(value) => {
            for part in value.split(',') {
                let (start, end) = part.split_once('-').unwrap_or((part, part));
                let (start, end) = (line_number(start)?, line_number(end)?);
                if end < start {
                    return Err(CodeIntelError::bad_request("reversed line range"));
                }
                if !value.contains(',') && end - start + 1 > limit {
                    return Ok(overview(start, end));
                }
                selected[start - 1..end].fill(true);
            }
        }
        None => {
            for symbol in symbols
                .iter()
                .filter(|s| matches!(s.kind.as_str(), "function" | "method"))
            {
                if let Some(body) = symbol.body_range {
                    let end = body.end.line.saturating_sub(1).min(lines.len());
                    if body.start.line < end {
                        selected[body.start.line..end].fill(false);
                    }
                }
            }
            // Keep nested declarations visible even inside a folded function.
            for symbol in symbols {
                if let Some(line) = selected.get_mut(symbol.decl_range.start.line - 1) {
                    *line = true;
                }
            }
            for b in blocks {
                selected[b.start - 1] = true;
                selected[b.end - 1] = true;
                if b.end - b.start > 3 {
                    if let Some(n) = b.last_statement {
                        selected[n - 1] = true;
                    }
                }
            }
        }
    }
    let visible: Vec<_> = lines
        .iter()
        .enumerate()
        .filter(|(i, _)| selected[*i])
        .collect();
    let truncated = visible.len() > limit;
    let count = visible.len().min(limit);
    let rows: Vec<_> = (0..count)
        .map(|n| {
            let pos = if count > 1 && truncated {
                n * (visible.len() - 1) / (count - 1)
            } else {
                n
            };
            let (i, text) = visible[pos];
            SourceLine { line: i + 1, text }
        })
        .collect();
    let omitted = if selection.is_none() {
        shape::omissions(&rows, 1, lines.len())
    } else if truncated {
        // For disjoint selections, report only missing lines the caller requested.
        for row in &rows {
            selected[row.line - 1] = false;
        }
        let mut gaps = Vec::new();
        let mut start = None;
        for (i, missing) in selected.into_iter().chain([false]).enumerate() {
            if missing {
                start.get_or_insert(i + 1);
            } else if let Some(n) = start.take() {
                gaps.push([n, i]);
            }
        }
        gaps
    } else {
        Vec::new()
    };
    Ok(Selection {
        lines: rows,
        omitted,
        truncated,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code_intel::parser::SourceLanguage;
    use std::path::Path;

    #[test]
    fn folding_keeps_methods_and_disjoint_reads_keep_original_positions() {
        let source = "impl A {\n fn first() {\n  work();\n }\n fn other() {}\n}";
        let parsed = SourceParser::default()
            .parse(SourceLanguage::Rust, source)
            .unwrap();
        let symbols = extract_symbols(&parsed, source, Path::new("/root"), "a.rs");
        let numbers = |selection| {
            select_lines(
                source,
                &symbols,
                &shape::blocks(&parsed, source),
                selection,
                20,
            )
            .unwrap()
            .lines
            .into_iter()
            .map(|line| line.line)
            .collect::<Vec<_>>()
        };
        assert_eq!(numbers(None), [1, 2, 4, 5, 6]);
        assert_eq!(numbers(Some("block=3")), [2, 3, 4]);
        assert_eq!(numbers(Some("2,5-6")), [2, 5, 6]);
        let disjoint = select_lines(source, &symbols, &[], Some("1-3,5-6"), 2).unwrap();
        assert_eq!(
            disjoint.lines.iter().map(|r| r.line).collect::<Vec<_>>(),
            [1, 6]
        );
        assert_eq!(disjoint.omitted, [[2, 3], [5, 5]]);
    }
}
