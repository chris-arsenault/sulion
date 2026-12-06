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
        let rows = shape::summarize(&lines, start, end, limit, blocks, symbols);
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
                    let body_end = body.end.line.min(lines.len());
                    let closing_brace = body_end > symbol.decl_range.start.line
                        && lines
                            .get(body_end.saturating_sub(1))
                            .is_some_and(|l| l.trim().starts_with('}'));
                    let fold_start =
                        if body.start.line > symbol.decl_range.start.line && !closing_brace {
                            // Indent-delimited body (e.g. Python): body starts on the first inner line.
                            body.start.line.saturating_sub(1)
                        } else {
                            body.start.line
                        };
                    let fold_end = if closing_brace {
                        body_end.saturating_sub(1)
                    } else {
                        body_end
                    };
                    if fold_start < fold_end && fold_end <= lines.len() {
                        selected[fold_start..fold_end].fill(false);
                    }
                }
            }
            // Keep nested declarations visible even inside a folded function.
            for symbol in symbols {
                if let Some(line) = selected.get_mut(symbol.decl_range.start.line.saturating_sub(1))
                {
                    *line = true;
                }
            }
        }
    }
    let visible: Vec<_> = lines
        .iter()
        .copied()
        .enumerate()
        .filter(|(i, _)| selected[*i])
        .collect();
    let truncated = visible.len() > limit;
    let rows = if selection.is_none() && truncated {
        prioritize_visible(&lines, &visible, symbols, limit)
    } else {
        let count = visible.len().min(limit);
        (0..count)
            .map(|n| {
                let pos = if count > 1 && truncated {
                    n * (visible.len() - 1) / (count - 1)
                } else {
                    n
                };
                let (i, text) = visible[pos];
                SourceLine { line: i + 1, text }
            })
            .collect()
    };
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

/// Rank visible whole-file lines so declarations survive tight budgets ahead of
/// closing braces and blank lines.
fn prioritize_visible<'a>(
    lines: &[&'a str],
    visible: &[(usize, &'a str)],
    symbols: &[ExtractedSymbol],
    limit: usize,
) -> Vec<SourceLine<'a>> {
    let mut decl_lines = vec![false; lines.len()];
    for symbol in symbols {
        if let Some(slot) = decl_lines.get_mut(symbol.decl_range.start.line.saturating_sub(1)) {
            *slot = true;
        }
    }
    let last_idx = visible.last().map(|(i, _)| *i);
    let rank_of = |i: usize, text: &str| -> u8 {
        if i == 0 || Some(i) == last_idx || decl_lines[i] {
            0
        } else if !text.trim().is_empty() {
            1
        } else {
            2
        }
    };
    let mut chosen = Vec::with_capacity(limit);
    for rank in 0..=2 {
        if chosen.len() >= limit {
            break;
        }
        let bucket: Vec<_> = visible
            .iter()
            .copied()
            .filter(|(i, text)| rank_of(*i, text) == rank)
            .collect();
        let take = bucket.len().min(limit - chosen.len());
        for k in 0..take {
            let pos = if take > 1 && bucket.len() > take {
                k * (bucket.len() - 1) / (take - 1)
            } else {
                k
            };
            let (i, text) = bucket[pos];
            chosen.push(SourceLine { line: i + 1, text });
        }
    }
    chosen.sort_by_key(|row| row.line);
    chosen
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

    #[test]
    fn whole_file_folding_hides_inner_branches_and_preserves_declarations_under_budget() {
        let py = "\
import os

def alpha(x):
    if x:
        for i in range(10):
            print(i)
    else:
        return 0
    return x

def beta(y):
    if y:
        return y
    return 1
";
        let parsed = SourceParser::default()
            .parse(SourceLanguage::Python, py)
            .unwrap();
        let symbols = extract_symbols(&parsed, py, Path::new("/root"), "m.py");
        let blocks = shape::blocks(&parsed, py);
        let folded = select_lines(py, &symbols, &blocks, None, 20).unwrap();
        let kept: Vec<_> = folded.lines.iter().map(|r| r.text).collect();
        assert!(kept.contains(&"def alpha(x):"), "{kept:?}");
        assert!(kept.contains(&"def beta(y):"), "{kept:?}");
        assert!(!kept.iter().any(|l| l.contains("if x:")), "{kept:?}");
        assert!(!kept.iter().any(|l| l.contains("return 0")), "{kept:?}");

        let tight = select_lines(py, &symbols, &blocks, None, 3).unwrap();
        let tight_text: Vec<_> = tight.lines.iter().map(|r| r.text).collect();
        assert!(tight_text.contains(&"def alpha(x):"), "{tight_text:?}");
        assert!(tight_text.contains(&"def beta(y):"), "{tight_text:?}");
    }
}
