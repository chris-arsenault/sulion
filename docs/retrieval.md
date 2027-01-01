# Retrieval API

Sulion exposes an agent-facing retrieval service at `SULION_RETRIEVAL_URL`.
PTYs receive `SULION_RETRIEVAL_TOKEN` automatically; agents should use
`sulion-retrieve` or `sulion retrieve ...` rather than hand-building requests.

The retrieval service reads canonical Sulion Postgres tables directly. It does
not maintain a duplicate transcript-text projection. Semantic search stores
embedding vectors plus source keys in `retrieval_embeddings` (and plan/phase
vectors in `plan_embeddings`); result text is loaded from `event_blocks`,
timeline tables, and plan records at query time.

## CLI

Brain, Retrieve, Plan and Archive default to the calling terminal's tenant.
Use `--tenant NAME` or `--all-tenants` to read across tenants. Repository
and session filters still apply inside that selection. For example,
`sulion retrieve sessions --scope all --tenant sulion` lists bot sessions
across repositories. Index reset and reindex stay in the caller's tenant.

The retrieval service resolves ownership from the PTY or agent session
identity. Requests without either identity default to personal. The
`x-sulion-tenant` header carries an explicit selection (`*` for all tenants).

```sh
sulion-retrieve search "what did we decide about retrieval" --limit 5
sulion-retrieve search "terraform state mv" --include tools --mode lexical
sulion-retrieve search "rg semantic" --include tools --include-low-value --tool-category utility
sulion-retrieve search "words the user said" --include user --mode lexical
sulion-retrieve file-history backend/src/retrieval/search.rs
sulion-retrieve turn <agent-session-uuid> <turn-id>
sulion-retrieve plan <plan-uuid> --phase <phase-uuid> --history
sulion-retrieve reindex --repo sulion
sulion-retrieve reset --confirm
sulion-retrieve index-status
sulion-retrieve facets
```

The CLI adds auth and context headers from the PTY environment:

- `SULION_REPO_NAME`
- `SULION_WORKSPACE_ID`
- `SULION_PTY_ID`
- current working directory

Repo scope is the default. Session scope is explicit:

```sh
sulion-retrieve search "exact thing" --scope session --session <agent-session-uuid>
```

Use `--json` when another tool needs stable machine-readable output.

Default search surfaces:

1. **Current Brain guidance** (`brain_guidance`) — matching mandatory and
   relevant active Brain memories for the requested repo/scope, shown separately
   above historical transcript hits so current rules are never drowned out by
   older history.
2. **Matching plans and phases** — searched independently via lexical and
   semantic (`plan_embeddings`) retrieval, hydrated with their best matching
   linked discussion turns (`change`, `execution`, `planning_context`), and
   ranked alongside transcript results without crowding out direct hits.
3. **Matching sessions by topic** (up to two by default) and **episode-grouped
   transcript hits** — adjacent turns in the same topic range or unindexed
   proximity cluster fold into one episode (with up to two chronological turns
   hydrated) and cap per-session repetition across multi-session results.
4. **Bounded 1-hop provenance links** (`related_links`) — each hit can attach
   up to two tenant-visible links across plan branches, child subagent
   sessions, and turns with confirmed writes to the same file.

Add `--include user` when looking for standalone user prompts, and use
`--mode lexical` when their wording is known. `facets` reports indexed scope;
`index-status` reports semantic backlog. A pending-index warning means
semantic results may lag even though lexical history is available.

## Session topics

```sh
sulion-retrieve sessions "security breaches" --scope all
sulion-retrieve sessions "credential exposure" --repo sulion --json
sulion-retrieve search "credential exposure" --include topics --mode lexical
```

A topic query searches closed conversations, grouped by agent session UUID.
The service returns each matching range in chronological order. For instance,
one result can cover turns 1–3 and 8–9 with another subject in between.
`first_turn` and `last_turn` count main conversation turns from one.
`turn_ids` gives their original IDs in order for `sulion-retrieve turn SESSION_UUID TURN_ID`.
A description identifies the subject under discussion. Read those turns before
claiming an incident occurred or describing its outcome.

Both query commands use `GET /v1/search?q=...&include=topics`. The limit counts
sessions. Continue with `--offset N` using `next_offset` until it is absent.
The default hybrid mode combines word matches and semantic similarity.
Warnings flag missing summaries or pending topic embeddings in the requested
scope. Use ordinary transcript search for active and unindexed sessions.
`sessions` without a query still lists sessions and includes the full topic list
when available. Explicit transcript filters such as `--include user-only` keep
generated descriptions out of the results.

## Plan lookup and source turns

Use `sulion-retrieve search "the user's phrase" --include user-only --mode lexical`
to search just the user's words, including retained prompts from archived turns.
The existing `--include user` search also considers plans and digests.
Turn output lists operation numbers. Open one result with
`sulion-retrieve operation <session> <turn> <number>`. Pipe its text to
`rg` to locate a diagnostic, or use `--json` for the structured payload.
Archived, pending and missing output have distinct statuses.

Text searches retrieve plans and phases independently (lexical + semantic over
`plan_embeddings`) and fuse lexical, semantic, and exact-literal lanes using
Reciprocal Rank Fusion (RRF). A matching transcript hit can also surface its
plan. Plan hits carry the title, synopsis, stable plan ID, linked turn count,
related branches, and any phase or turn that supplied the best match. Tool and
file filters return the corresponding transcript evidence.

`sulion-retrieve plan <plan-uuid>` reads the plan, branch references, and source
turns. Add `--phase <phase-uuid>` to inspect one phase, or `--history` to see its
audit events and before/after details. Open any source with
`sulion-retrieve turn <agent-session-uuid> <turn-id>`.

- `change` links an audit event to the primary turn that contains it. A phase
  edit links to each phase explicitly affected by the edit.
- `execution` identifies turns that started while the plan was attached and a
  phase was in progress. When several phases were in progress, the execution
  link belongs to the plan.
- `planning_context` covers earlier turns in the creating session after the
  previous plan detached, and turns on an attached active plan between
  execution phases. It indicates surrounding discussion.

Links resolve from retained timeline and plan records, including turns
projected after the audit event was written. Changes made without a transcript
session still appear in the audit. Branches have their own turn links and are
reachable from their parent phases.

`GET /v1/plans?plan_id=<uuid>` serves the same record. Optional `phase_id` scopes
it to one phase and `history=true` adds audit events. The route uses the same
retrieval bearer authentication as search and turn lookup.

## Turn lookup, evidence, and file history

`sulion-retrieve turn <agent-session-uuid> <turn-id>` returns a compact markdown
digest: the prompt, assistant text, and one header per tool call. For shell
operations, the digest prefers the actual command text and retains up to 400
characters for non-trivial tooling invocations so complex commands remain
readable even after archive purge. Full tool inputs, diffs, and outputs stay in
canonical blocks and `timeline_operations` and can be inspected with
`sulion-retrieve operation <session> <turn> <number>`.

Search hits attach **query-relevant turn evidence** (`evidence`):

- Ranks the turn's candidate operations by exact matched `operation_ord`, local
  matches on query terms, file paths, distinctive numbers, and error text across
  inputs and outputs, actual errors / silent nonzero shell exit codes (`exit_code`),
  subagent finals, and non-trivial tooling runs.
- Returns the top 4 most relevant operations (falling back to chronological
  order on ties) with focused excerpts (`excerpt`), `operation_ord`, `exit_code`,
  and `total_operations`.
- Detects silent nonzero exit codes in shell output (`Command exited with code N`,
  `Process exited with code N`, `exit code N` for `N != 0`) so wrapper exit
  status does not mask failed commands.

`file-history <repo-relative-path>` lists turns that touched the path within
the selected repository. Every file touch carries `change_kind`:

- `confirmed_edit` — a write/edit operation that completed without error (`is_write: true`)
- `attempted_edit` — a write/edit operation that errored or remained pending (`is_write: false`)
- `committed_ref` — an in-repo `git commit` whose output directly evidenced a commit SHA (`commit_sha`)
- `reference` — reads, inspections, and command mentions (`is_write: false`)

Shell commands track per-segment directory changes (`cd <dir>`, `git -C <dir>`)
so relative paths inside out-of-repo segments are never attributed to the
session's repository. When a local checkout exists at `/home/sulion/repos/<repo>`
and contains the verified `commit_sha`, CLI output displays an on-demand
`git -C <repo> show --stat <sha>` pointer. Collection-session access does not
broaden retrieval to all group members; choose the relevant repo explicitly
when needed.

## Archived sessions

A session the archive loop has purged keeps only its turn digest (see
[`ingestion.md`](ingestion.md#retention-boundary)). Retrieval still answers
for it, at turn granularity:

- `search` returns `turn_digest` hits (and `user_prompt` hits with full
  archived parity) for purged sessions whenever the include set covers
  assistant, user, or summary text: lexical full-text over the turn markdown
  and prompt, semantic over both `turn_digest` and archived `user_prompt`
  embedding sources. Results and evidence packets carry `archived: true`;
  evidence lists the turn's files (including `change_kind` and `commit_sha`)
  from `files_json` and no operations.
- `turn` returns the same markdown it always did, with `archived: true` and a
  restore hint.
- `file-history` unions per-touch rows of live sessions with the digest
  file lists of purged ones.
- Tool-scoped search (`--include tools`, `--tool-name`, `--tool-category`),
  operation detail, and tool output need the session restored:
  `sulion archive restore --session <uuid>`.

A `sulion-retrieve reset` rebuilds archived history too: the backfill
enumerates `turn_digest` and archived `user_prompt` sources alongside live
families.

## Search

`GET /v1/search`

Required query:

- `q`

Common query parameters:

- `scope=repo|session|all`, default `repo`
- `repo`
- `agent_session_uuid`
- `include=assistant,user,user-only,summary,tool_call,tool_result,tool_error,tools,topics`
- `include_low_value=true`
- `search_mode=hybrid|lexical|semantic`, default `hybrid`
- `tool_category`
- `tool_name`
- `file_path`
- `errors_only=true`
- `since`, `until`
- `limit`

Hybrid search fuses lexical, semantic, and exact-literal matches using
Reciprocal Rank Fusion (RRF). Omitting `include` enables assistant text,
matching plans, current Brain guidance, and session topic matches. Use
`include=topics` alone for session discovery or `include=assistant` to omit
topics. Tool usage is excluded unless explicitly requested with `include=...`
or implicitly requested by passing `tool_category` / `tool_name`.

Low-value tool mechanics stay excluded unless `include_low_value=true`:

- Always hidden by default: edit payload mechanics (`apply_patch`, `edit`,
  `write`), inspection call mechanics (`read`, `glob`, `grep`, `view_image`),
  and `write_stdin`.
- Shell tools (`bash`, `exec_command`, `run_command`, `exec`) are classified by
  their command: pure inspection/navigation/polling commands (`ls`, `rg`,
  `grep`, `cat`, `sed`, `head`, `tail`, `pwd`, `wc`, `find`, `git status`,
  `git diff`, `git log`, `echo`, `sleep`) stay hidden unless
  `include_low_value=true`, while non-trivial tooling runs (`terraform`,
  `vitest`, `pytest`, `cargo test`, `kubectl`, `aws`, `make`, `curl`,
  `git commit`/`push`, etc.) are visible and searchable by default.

Plan results use `source_kind: "plan"` and `plan_id`. Transcript results include:

- source identity (`source_kind`, `agent_session_uuid`, turn/offset fields)
- repo/session metadata
- snippet and preview text
- query-relevant per-turn evidence (`operations` with `excerpt`/`exit_code`, `total_operations`, `file_touches` with `change_kind`/`commit_sha`)
- chronological `episode_turns` when multiple turns from the same episode matched
- bounded 1-hop `related_links`
- `tool` details for tool result kinds

## Semantic Indexing

`POST /v1/reindex`

```json
{
  "repo": "sulion",
  "agent_session_uuid": null
}
```

This starts durable cursor backfills for matching assistant/user/summary text,
archived digests/prompts, operation errors/subagent finals, and plans/phases.
It does not scan transcripts or call the embedding service in the request path.
The background retrieval indexer advances those backfills in keyset batches,
marks changed or missing source keys pending, and drains pending sources
through the embedding service at `SULION_RETRIEVAL_EMBEDDING_URL`, defaulting
to `http://192.168.66.3:5361`.

On startup, if the semantic source-state tables are empty, the retrieval service
automatically schedules the initial repo-wide cursor backfills. The worker runs
continuously while backfills or pending sources exist, then falls back to the
idle interval configured by `SULION_RETRIEVAL_INDEX_SECONDS` (default 300s).

`GET /v1/index/status` reports pending, indexed, failed, and deleted semantic
source counts, running/failed backfill counts, cumulative backfill rows seen,
and the embedding count for the active model.

`POST /v1/index/reset` (body `{"confirm": true, "reschedule": true}`) drops all
embeddings and the backfill/source queue, then reschedules a full rebuild under
the current source-selection and chunking rules. It is the supported way to
rebuild from scratch: it runs under the same indexer lock as the background
crawler, so it never truncates tables out from under an in-flight backfill, and
the service — not a raw SQL wipe — orchestrates the restart. `confirm` is
required; pass `"reschedule": false` to wipe without scheduling a rebuild.
Transcript text is untouched; only the derived embedding state is reset.

## Chunking and Embedding Model

Long prose sources (assistant/user/summary text, turn digests, and `agent`
subagent finals) are split into `SULION_RETRIEVAL_EMBEDDING_MAX_CHARS`-sized
chunks (default 6000 chars), up to `SULION_RETRIEVAL_EMBEDDING_CHUNK_MAX`
(default 10) per source; the tail beyond the cap is dropped. Before embedding
prose turns (`user_prompt`, `assistant_text`, `turn_digest`), the indexer
prepends a compact, bounded deterministic context header (`repo`, `plan`/`phase`,
`topic`, and deduplicated non-trivial shell command prefixes) to the embedding
input only (never persisted to transcript text or shown in quotes). Each chunk
is one row in `retrieval_embeddings`, keyed by `(embedding_model, source_key,
chunk_ord)`; `retrieval_embedding_sources` stays one row per source, so index
status and source counts remain source-based while `embedding_count` counts
chunks. Search collapses multiple chunk hits of one source to its best-scoring
chunk.

Standalone `tool_call` sources are not embedded — command intent is captured in
the turn's deterministic embedding context header and searchable lexically.
Among operation outputs, `tool_error` keeps a capped error message and `agent`
subagent finals are embedded in full; routine command output, file reads,
writes, diffs, image payloads, and MCP dumps are not embedded.

The default embedding model is Amazon Titan Text Embeddings V2
(`amazon.titan-embed-text-v2:0`) at 1024 dimensions (configured via
`SULION_RETRIEVAL_EMBEDDING_MODEL` and `SULION_RETRIEVAL_EMBEDDING_DIMENSIONS`,
default `SULION_RETRIEVAL_SEMANTIC_MIN_SCORE=0.25`). Vectors live in
`embedding_vector vector(1024)` under an HNSW index (for `retrieval_embeddings`,
`plan_embeddings`, `session_topic_embeddings`, and `brain_embeddings`); both
column dimension and index validity are enforced at startup. There is no
`REAL[]` copy and no exact-scan fallback: pgvector is required.

Embedding writes are batched, and timeline reprojection preserves unchanged
operation source hashes and embeddings. Only changed or removed sources need
reconciliation.

The browser UI exposes the same backfill scheduling path from the sidebar admin controls.
That action calls the authenticated backend endpoint
`POST /api/admin/retrieval/reindex`; the backend proxies the scheduling
request once with `SULION_RETRIEVAL_TOKEN`, so the static retrieval token is
never sent to the browser.
