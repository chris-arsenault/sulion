# Code Intelligence

Sulion code intelligence is an agent-facing structural navigation contract for
source repos and workspaces. It is independent of transcript retrieval and has
no browser UI surface.

Status: this document defines the canonical contract. The service skeleton,
parser, indexer, real CLI, and `/v1/help`, `/v1/status`, `/v1/index/status`,
`/v1/refresh`, `/v1/outline`, `/v1/find`, `/v1/def`, `/v1/refs`,
`/v1/search`, `/v1/patch`, and `/v1/pack` service routes exist. Semantic
`def`/`refs` resolution is the primary path for Rust, TypeScript, TSX, and
JavaScript: the service keeps persistent language servers for recently active
roots and labels any syntactic fallback explicitly. TypeScript, TSX,
JavaScript, and JSX share one TypeScript-family language server per root.
Semantic servers start lazily, expire after an idle timeout, and are bounded by
a global active-server cap.

Durable design decisions live in
[`adrs/0001-code-intelligence-agent-tool.md`](adrs/0001-code-intelligence-agent-tool.md).

## Agent Entry Point

Agents should learn one command:

```sh
sulion-code help
```

`sulion-code` is the documented PTY-facing command. Internally it may delegate
to `/usr/local/bin/sulion code ...`, but agent instructions should use
`sulion-code`.

Scope is inferred from the current working directory and Sulion PTY
environment. To query a different repo or workspace, change directories first.

## Global Options

Only two global options are part of the canonical interface:

```sh
--json
--budget small|normal|large
```

- `--json` returns stable machine-readable output with `schema_version`.
- `--budget` controls output size. `normal` is the default.

Avoid adding repo, workspace, precision, or backend selector flags to the
canonical path. The service owns those choices.

## Commands

```sh
sulion-code help
sulion-code status
sulion-code index-status
sulion-code refresh [path]
sulion-code outline [path]
sulion-code find <symbol-or-name>
sulion-code def <path:line[:col] | symbol-id>
sulion-code refs <path:line[:col] | symbol-id>
sulion-code search <lang> <pattern> [path]
sulion-code patch <lang> <pattern> <rewrite> [path]
sulion-code pack <file | path:line-line | symbol-id> [lines | block=N]
```

### help

Prints the concise command reference agents should read at the start of a new
session.

Example:

```sh
sulion-code help
```

### status

Shows the inferred root, index freshness, supported languages, semantic
availability, language-server health, active warmed roots, steady-state timeout,
first-use warmup timeout, idle eviction timeout, active server count, server
cap, fallback behavior, and three useful next commands.

Example:

```sh
sulion-code status
```

### index-status

Shows the current root's indexing backlog, deleted-file count, latest indexed
timestamp, and latest worker job. This is the narrow status endpoint for
checking whether background indexing has caught up.

Example:

```sh
sulion-code index-status
```

### refresh

Marks the current root or a path within it dirty for the background indexer.
It discovers supported files, marks them `pending`, and marks missing files
deleted. It does not parse files, replace symbols, or create indexing jobs in
the request path. Other commands read the current index and return
stale/partial warnings rather than indexing the root inline.

On service startup, code-intel performs one background discovery pass over the
allowed roots so a fresh deployment starts indexing without a manual refresh.
After that, the periodic worker only drains pending files; it keeps looping
quickly while a backlog exists and sleeps on the idle interval when caught up.

Examples:

```sh
sulion-code refresh
sulion-code refresh backend/src/api
```

### outline

Returns a compact structural outline for a file or directory. Bodies are elided
unless needed for a budgeted context pack.

Examples:

```sh
sulion-code outline backend/src/main.rs
sulion-code outline backend/src/api --budget small
```

### locate

`sulion-code locate 'when can a queued prompt be sent?'` ranks source
passages and returns ranges that `pack` can open. The service ranks lexical
candidates by term coverage and rarity. Python modules, including .pyi files,
participate in discovery, outline, structural search and edit proposals.
Set `SULION_CODE_JUDGE_URL` to a
trusted local chat-completions endpoint and `SULION_CODE_JUDGE_MODEL` to
the served model to screen the workspace paths for likely implementations.
The judge scores source passages from those files alongside the lexical
candidates. Results include relevance scores and how much source it reviewed.
With no judge or an
unusable ranking, the result identifies the lexical candidates.

### find

Finds matching symbols by name. The response is ranked and range-addressable.

Example:

```sh
sulion-code find RetrievalState
```

### def

Finds the definition for a file position or symbol id. For Rust, TypeScript,
TSX, and JavaScript, the service uses the persistent semantic language-server
runtime. The first semantic request for a root/language may wait for workspace
warmup; later requests reuse the same active server until it expires idle or is
evicted by the global cap. If semantic resolution is unavailable or returns no
in-root location, the response includes an explicit fallback warning before
returning syntactic index results.

Examples:

```sh
sulion-code def backend/src/retrieval.rs:145
sulion-code def sym_01J...
```

### refs

Finds references for a file position or symbol id through the persistent
semantic runtime for Rust, TypeScript, TSX, and JavaScript. Results carry
confidence so agents can tell semantic references from syntax-based
approximations. Syntactic fallback is visible in `warnings` and never presented
as semantic certainty.

Example:

```sh
sulion-code refs backend/src/retrieval.rs:145:12
```

### search

Runs structural search with an ast-grep pattern.

Examples:

```sh
sulion-code search rust 'impl $TYPE { $$$ }' backend/src
sulion-code search tsx '<$COMP $$$ />' frontend/src
```

### patch

Previews a structural rewrite. The JSON result also carries snapshot-bound
replacements for the matched files. Pipe it to the same native edit preparation
command used for semantic renames. Apply its output with the native editor.

Example:

```sh
sulion-code patch rust 'foo($A)' 'bar($A)' backend/src --json | sulion-code prepare -
```

### pack

For a live file read, use `sulion-code pack <path>`. Multiline function bodies
fold while method declarations keep their original line numbers. Supply
`2-6,19-21` to read disjoint lines or `block=19` to read the closest
syntax block enclosing line 19. A budgeted overview keeps control-flow
boundaries and the ending, and lists omitted line ranges for further reads.
The result includes that file's parse status.
An indexed outline or pack for a file also reports health at file scope.

File selections, indexed ranges and symbols all return a SHA-256 snapshot of
the source file. To replace a block whose opening line was 7, pass
`sulion-code prepare PATH SNAPSHOT '[{"block":7,"new":"..."}]'`.
For an inclusive line range, use `{"start":7,"end":10,"new":"..."}`.
The CLI keeps the latest verified read of each path in its PTY-local cache
so a moved target can be matched against its original text. Explicit
`old` text is also supported. Supply multiple replacements
for the same file in one array. The command reads the current file and emits a
single Codex patch and exact-string replacements. Apply the chosen representation
with the harness's native editor. A unique relocated block can follow an indentation
shift. Ambiguous targets, overlaps, and changes to relative indentation require
a fresh read. The editor performs its own final context check at write time.

For a symbol or `path:line-line`, the bundle also includes the primary
signature, containing symbols, imports, and reference or test-reference rows.

### Semantic navigation and edits

Use `sulion-code implementation`, `type-def` or `hover` with a position or
symbol ID for language-server results. Structural search and rewrite previews
also accept Python, Bash and SQL. A JSON member query such as `"name": $V` captures
the complete matching value.

`sulion-code rename TARGET NEW_NAME` requests an LSP WorkspaceEdit, and
`actions TARGET` lists code actions at a position. Edit ranges in these
server responses are zero-based UTF-16 positions. Use the native editor
to apply a selected change. Pipe `rename --json` output to `sulion-code prepare -`,
or pipe `actions --json` to `sulion-code prepare - --action N` to select a
one-based action. Preparation checks all proposed files against their original
snapshots and returns one Codex patch covering them together, plus exact-string
replacements grouped by file for Claude. A file
operation or unsupported target includes the reason a native proposal is
unavailable. `diagnostics PATH:1` synchronizes the file
and compares the server's findings with the previous report from that
server process. Findings can be baseline, new, unchanged or resolved.
Push-only servers may omit their document version. The report identifies
that case and includes the snapshot of the source sent to the server.

## Text Output Contract

Default text output is for agents deciding what to inspect next. It should be
compact, deterministic, and range-addressable.

Every result should include:

- file path
- start and end range
- symbol or match kind
- name or short label
- confidence
- freshness
- truncation or parse warnings when present

Example shape:

```text
backend/src/retrieval.rs:136-260 syntactic fresh struct RetrievalState
  impl methods: from_config, from_pool_for_tests, refresh_vector_capabilities
  next: sulion-code pack backend/src/retrieval.rs:136-260
```

## JSON Output Contract

JSON output uses stable snake_case fields and includes `schema_version`.

Common envelope:

```json
{
  "schema_version": 1,
  "command": "outline",
  "root": {
    "kind": "workspace",
    "name": "sulion",
    "path": "/home/sulion/workspaces/sulion/example"
  },
  "freshness": "fresh",
  "confidence": "syntactic",
  "warnings": [],
  "results": []
}
```

Range shape:

```json
{
  "path": "backend/src/retrieval.rs",
  "start_line": 136,
  "start_col": 1,
  "end_line": 260,
  "end_col": 2
}
```

Symbol result shape:

```json
{
  "id": "sym_01J...",
  "kind": "struct",
  "name": "RetrievalState",
  "qualified_name": "retrieval::RetrievalState",
  "signature": "pub struct RetrievalState",
  "range": {
    "path": "backend/src/retrieval.rs",
    "start_line": 136,
    "start_col": 1,
    "end_line": 260,
    "end_col": 2
  },
  "confidence": "syntactic",
  "freshness": "fresh"
}
```

Patch result shape:

```json
{
  "schema_version": 1,
  "command": "patch",
  "matches": 2,
  "applied": false,
  "diff": "--- a/backend/src/example.rs\n+++ b/backend/src/example.rs\n..."
}
```

## Confidence

Every answer reports confidence:

- `semantic`: language-server-backed result.
- `syntactic`: Tree-sitter/index-backed result.
- `mixed`: semantic result with syntactic fallback rows.
- `stale`: answered from an index known to be out of date.
- `partial`: parse errors, unsupported files, or budget truncation affected the
  answer.

Syntactic results must not be presented as semantic certainty.

## Troubleshooting

- If `sulion-code` is not found, the current deployment does not include the
  code-intelligence CLI yet.
- If `sulion-code` reports `SULION_CODE_INTEL_URL` or
  `SULION_CODE_INTEL_TOKEN` is missing, the shell is not running with Sulion PTY
  code-intelligence environment forwarding.
- If `status` reports a semantic language as `missing`, install or package the
  full runtime named in `last_error` (for Rust this means `rust-analyzer`,
  `cargo`, and `rustc`, not just the analyzer binary).
- If `status` reports a semantic language as `warming`, the first request for
  that root/language is still loading workspace state. Subsequent requests reuse
  the warmed server until it expires idle or is evicted by the active-server
  cap.
- If `status.semantic.active_servers` is at `max_active_servers`, the next
  semantic request may evict the least-recently-used idle server. If all active
  servers are busy, the command returns explicit syntactic fallback instead of
  spawning beyond the cap.
- If `status` reports a stale index, run `sulion-code refresh`, then check
  `sulion-code index-status` until the pending count drains.
- If a file has parse errors, `outline`, `find`, and `search` may still return
  partial results; check the confidence and warnings fields.
- If `def` or `refs` returns syntactic confidence, check `status.semantic` for
  the missing runtime dependency, startup mode, health, timeout, or fallback
  reason.
