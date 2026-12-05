use anyhow::ensure;
use serde_json::{json, Value};
use similar::{DiffTag, TextDiff};
use std::path::Path;

/// Describe replacements against exactly the bytes used to calculate a rewrite.
pub(super) fn file_proposal(path: &Path, source: &str, changed: &str) -> anyhow::Result<Value> {
    ensure!(
        source.ends_with('\n') == changed.ends_with('\n'),
        "end-of-file newline change requires native review"
    );
    let diff = TextDiff::from_lines(source, changed);
    let mut hunks = Vec::new();
    for ops in diff.grouped_ops(1) {
        // A context line outside the changed block can have a different indent.
        // Keep that context only when the old lines alone cannot locate a stale edit.
        let mut changed_ops = ops.iter().filter(|op| op.tag() != DiffTag::Equal);
        let Some(first_change) = changed_ops.next() else {
            continue;
        };
        let last_change = changed_ops.next_back().unwrap_or(first_change);
        let changed_lines =
            &diff.old_slices()[first_change.old_range().start..last_change.old_range().end];
        let unique = !changed_lines.is_empty()
            && diff
                .old_slices()
                .windows(changed_lines.len())
                .filter(|w| *w == changed_lines)
                .take(2)
                .count()
                == 1;
        let (first, last) = if unique {
            (first_change, last_change)
        } else {
            (&ops[0], &ops[ops.len() - 1])
        };
        let old = diff.old_slices()[first.old_range().start..last.old_range().end].concat();
        let new = diff.new_slices()[first.new_range().start..last.new_range().end].concat();
        ensure!(
            !old.is_empty(),
            "empty-file edit needs a native file operation"
        );
        hunks.push(json!({"start":first.old_range().start+1,"old":old,"new":new}));
    }
    Ok(
        json!({"path":path, "snapshot":super::indexer::hash_bytes(source.as_bytes()), "hunks":hunks}),
    )
}
