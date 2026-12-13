---
name: sulion-code
description: Navigate source structurally with Sulion Code Intelligence, find definitions and callers, inspect syntax patterns, or prepare changes for the native editor.
---

# Sulion Code Intelligence

Start with `sulion-code help`. Scope follows the current directory and Sulion
workspace. Use `status` to confirm the root, index freshness, and semantic
support. Change directories to switch roots.

- For an unfamiliar behavior, run `locate 'behavior in plain language' [path]`.
  Use `outline` for structure or `find` for a known symbol name.
- Use `def`, `refs`, `implementation`, or `type-def` on a `path:line:column` or
  symbol ID to follow real code relationships. Treat syntactic fallback as
  approximate and inspect source to confirm the affected callers.
- Open returned ranges with `pack`. Specify `path:start-end` or pass
  `block=LINE` after the path to read the enclosing block. For tree patterns,
  use `search LANG 'PATTERN' [path]` with single quotes around metavariables.

`patch` and `rename` preview changes. Pipe their `--json` results into
`sulion-code prepare -`. For a code action use `actions TARGET --json` and
`prepare - --action NUMBER`. For a hand-authored replacement use
`prepare PATH SNAPSHOT HUNKS_JSON` with a snapshot from the source read.
Review the prepared patch or exact replacements and apply them with the
harness's native editor. Reread a stale or ambiguous target before retrying.

For an in-progress Git conflict, use `sulion conflict` to list unmerged files,
`sulion conflict PATH` for numbered regions, and `sulion conflict PATH NUMBER`
for both sides, any common base, the exact old text, and the snapshot. Prepare
the resolved replacement against that region and apply it with the native editor.
