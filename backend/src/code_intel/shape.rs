use super::parser::ParsedSource;
use super::symbols::ExtractedSymbol;
use serde::Serialize;
use tree_sitter::Node;

#[derive(Clone, Copy)]
pub(crate) struct Block {
    pub start: usize,
    pub end: usize,
    pub last_statement: Option<usize>,
    pub whole_lines: bool,
}

/// Declaration and control-flow boundaries from the same tree used for navigation.
pub(crate) fn blocks(parsed: &ParsedSource, source: &str) -> Vec<Block> {
    let lines: Vec<_> = source.lines().collect();
    let mut result = Vec::new();
    let mut cursor = parsed.tree.walk();
    loop {
        let node = cursor.node();
        if is_block(node) && !node.has_error() {
            let a = node.start_position();
            let b = node.end_position();
            let end = if b.column == 0 && b.row > a.row {
                b.row
            } else {
                b.row + 1
            };
            let alone = lines
                .get(a.row)
                .and_then(|s| s.get(..a.column))
                .is_some_and(|s| s.trim().is_empty())
                && (b.column == 0
                    || lines
                        .get(b.row)
                        .and_then(|s| s.get(b.column..))
                        .is_some_and(|s| s.trim().is_empty()));
            result.push(Block {
                start: a.row + 1,
                end,
                last_statement: node.child_by_field_name("body").and_then(|body| {
                    let mut children = body.walk();
                    body.named_children(&mut children)
                        .filter(|n| !n.is_extra())
                        .last()
                        .map(|n| n.start_position().row + 1)
                }),
                whole_lines: alone,
            });
        }
        if cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return result;
            }
        }
    }
}

fn is_block(node: Node<'_>) -> bool {
    node.child_by_field_name("body").is_some()
        || node.child_by_field_name("consequence").is_some()
        || matches!(
            node.kind(),
            "match_arm"
                | "else_clause"
                | "case_clause"
                | "switch_case"
                | "catch_clause"
                | "elif_clause"
                | "except_clause"
                | "finally_clause"
                | "decorated_definition"
        )
}

pub(crate) fn enclosing(
    blocks: &[Block],
    symbols: &[ExtractedSymbol],
    lines: &[&str],
    line: usize,
) -> Option<Block> {
    let declarations = symbols.iter().filter_map(|s| {
        let r = s.decl_range;
        let start = r.start.line;
        let end = if r.end.column == 1 && r.end.line > start {
            r.end.line - 1
        } else {
            r.end.line
        };
        if end > lines.len() || line < start || line > end {
            return None;
        }
        let whole_lines = lines[start - 1]
            .get(..r.start.column - 1)
            .is_some_and(|s| s.trim().is_empty())
            && (r.end.column == 1
                || lines[end - 1]
                    .get(r.end.column - 1..)
                    .is_some_and(|s| s.trim().is_empty()));
        Some(Block {
            start,
            end,
            whole_lines,
            last_statement: None,
        })
    });
    blocks
        .iter()
        .copied()
        .chain(declarations)
        .filter(|b| b.start <= line && line <= b.end)
        .min_by_key(|b| (b.start != line, b.end - b.start))
}

#[derive(Serialize)]
pub(crate) struct SourceLine<'a> {
    pub line: usize,
    pub text: &'a str,
}

/// Keep the ends, declarations, and syntax boundaries before using spare space for ordinary lines.
pub(crate) fn summarize<'a>(
    lines: &[&'a str],
    start: usize,
    end: usize,
    limit: usize,
    blocks: &[Block],
    symbols: &[ExtractedSymbol],
) -> Vec<SourceLine<'a>> {
    if start == 0 || end < start || end > lines.len() || limit == 0 {
        return Vec::new();
    }
    let mut priority = vec![3u8; end - start + 1];
    for n in start..=end {
        if lines[n - 1].trim().is_empty() {
            priority[n - start] = 4;
        }
    }
    for b in blocks {
        for n in [b.start, b.end] {
            if (start..=end).contains(&n) {
                priority[n - start] = priority[n - start].min(2);
            }
        }
        if let Some(n) = b.last_statement.filter(|n| (start..=end).contains(n)) {
            let rank = if b.end == end { 0 } else { 2 };
            priority[n - start] = priority[n - start].min(rank);
        }
    }
    for s in symbols {
        let n = s.decl_range.start.line;
        if (start..=end).contains(&n) {
            priority[n - start] = priority[n - start].min(1);
        }
    }
    priority[0] = 0;
    priority[end - start] = 0;
    let mut selected = Vec::new();
    for rank in 0..=4 {
        if selected.len() >= limit {
            break;
        }
        let choices: Vec<_> = (start..=end)
            .filter(|&n| priority[n - start] == rank)
            .collect();
        let count = choices.len().min(limit - selected.len());
        for i in 0..count {
            let j = if count > 1 {
                i * (choices.len() - 1) / (count - 1)
            } else {
                0
            };
            let n = choices[j];
            selected.push(SourceLine {
                line: n,
                text: lines[n - 1],
            });
        }
    }
    selected.sort_by_key(|r| r.line);
    selected
}

pub(crate) fn omissions(rows: &[SourceLine<'_>], start: usize, end: usize) -> Vec<[usize; 2]> {
    let mut gaps = Vec::new();
    let mut next = start;
    for row in rows {
        if row.line > next {
            gaps.push([next, row.line - 1]);
        }
        next = row.line + 1;
    }
    if next <= end {
        gaps.push([next, end]);
    }
    gaps
}
