use std::{collections::BTreeMap, path::Path};

use anyhow::{ensure, Context};
use serde_json::{json, Value};
use url::Url;

/// Keep the original server edit, including resource operations the native
/// editor cannot represent. A proposal covers every text edit or gives a reason.
pub(super) fn add_native_context(root: &Path, report: &mut Value) {
    if let Some(actions) = report.as_array_mut() {
        for action in actions {
            if action["edit"].is_object() {
                action["native"] = proposal(root, &action["edit"]);
            }
        }
    } else if report.is_object() {
        report["native"] = proposal(root, report);
    }
}

fn proposal(root: &Path, edit: &Value) -> Value {
    match files(root, edit) {
        Ok(files) => json!({"files":files}),
        Err(reason) => json!({"unavailable":reason.to_string()}),
    }
}

fn files(root: &Path, edit: &Value) -> anyhow::Result<Vec<Value>> {
    let root = root.canonicalize()?;
    let mut changes = BTreeMap::new();
    if let Some(map) = edit["changes"].as_object() {
        for (uri, edits) in map {
            changes.insert(
                uri.as_str(),
                edits.as_array().context("expected text edits")?,
            );
        }
    }
    if let Some(docs) = edit["documentChanges"].as_array() {
        for doc in docs {
            let uri = doc["textDocument"]["uri"]
                .as_str()
                .context("workspace edit includes a file operation")?;
            let edits = doc["edits"].as_array().context("missing document edits")?;
            ensure!(
                changes.insert(uri, edits).is_none(),
                "multiple ordered versions of one document"
            );
        }
    }
    let mut files = Vec::new();
    for (uri, edits) in changes {
        let path = Url::parse(uri)?
            .to_file_path()
            .map_err(|_| anyhow::anyhow!("expected a file URI"))?
            .canonicalize()?;
        let relative = path
            .strip_prefix(&root)
            .context("edit target is outside the workspace")?;
        let candidate = crate::code_intel::parser::source_file_candidate_in_root(
            &root,
            &path,
            &Default::default(),
        )?;
        ensure!(
            candidate.is_some(),
            "unsupported edit target {}",
            relative.display()
        );
        let source = std::fs::read_to_string(&path)?;
        let changed = apply_text_edits(&source, edits)?;
        files.push(crate::code_intel::edit::file_proposal(
            relative, &source, &changed,
        )?);
    }
    Ok(files)
}

fn offset(source: &str, starts: &[usize], position: &Value) -> anyhow::Result<usize> {
    let line = position["line"].as_u64().context("missing line")? as usize;
    let wanted = position["character"]
        .as_u64()
        .context("missing UTF-16 column")? as usize;
    let start = *starts.get(line).context("edit line is outside the file")?;
    let text = source[start..starts.get(line + 1).copied().unwrap_or(source.len())]
        .trim_end_matches(['\r', '\n']);
    let mut column = 0;
    for (i, c) in text.char_indices() {
        if column == wanted {
            return Ok(start + i);
        }
        column += c.len_utf16();
    }
    ensure!(column == wanted, "invalid UTF-16 column");
    Ok(start + text.len())
}

fn apply_text_edits(source: &str, edits: &[Value]) -> anyhow::Result<String> {
    let starts: Vec<_> = std::iter::once(0)
        .chain(source.match_indices('\n').map(|(i, _)| i + 1))
        .collect();
    let mut replacements = Vec::new();
    for edit in edits {
        let begin = offset(source, &starts, &edit["range"]["start"])?;
        let end = offset(source, &starts, &edit["range"]["end"])?;
        replacements.push((
            begin,
            end,
            edit["newText"]
                .as_str()
                .context("missing replacement text")?,
        ));
    }
    replacements.sort_by_key(|&(start, end, _)| (start, end));
    let mut changed = String::new();
    let mut cursor = 0;
    for (begin, end, text) in replacements {
        ensure!(
            cursor <= begin && begin <= end,
            "overlapping or reversed workspace edits"
        );
        changed.push_str(&source[cursor..begin]);
        changed.push_str(text);
        cursor = end;
    }
    changed.push_str(&source[cursor..]);
    Ok(changed)
}

#[test]
fn converts_utf16_edits_on_one_line_without_touching_an_adjacent_comment() {
    let source = "const icon = '🚀'; f(f());\n// f()\n";
    let edits: Vec<_> = [19,21].iter().map(|i|json!({"range":{"start":{"line":0,"character":i},"end":{"line":0,"character":i+1}},"newText":"run"})).collect();
    let changed = apply_text_edits(source, &edits).unwrap();
    assert_eq!(changed, "const icon = '🚀'; run(run());\n// f()\n");
}
