# Unified Plan Tree and terminal activity

Sulion plans are durable, repo-scoped relational trees for product direction,
design, slicing, and autonomous worker delivery. Every planning artifact — a
long-lived product subsystem (`capability`) or a concrete, finite work delta
(`task`) — is a node in `plan_nodes`. An agent or human can inspect, refine,
reparent, or dispatch work across terminal sessions, Plan MCP, and the browser
without sidecar files or compatibility shims.

## Data model

All planning data lives in relational tables scoped by repository and tenant
visibility (`visible_plan_nodes(scope)`):

- **`plan_nodes`:** multiple named root nodes (`parent_id IS NULL`) per
  repository, arbitrary nesting depth, and mutable `parent_id` (enabling
  reparenting and reordering with cycle checks). Each node carries:
  - `kind`: `capability | task` (default `task`)
  - `title`, uncapped Markdown `body`, and uncapped Markdown `acceptance`
  - single optimistic-concurrency `revision` counter
  - canonical `state` (validated by `kind`):
    - **`capability`** (`draft | active | canceled`): durable product
      subsystems or features (nouns, e.g., `Symbiotic Requiem`, `UI`,
      `Rendering Engine`) that hold living product vision/specs (`body`) and
      guidance entries. Capabilities can contain child `capability` and child
      `task` nodes, never close to `done`, are never dispatchable, and always
      remain visible in `sulion plan tree` as the living product skeleton.
    - **`task`** (`draft | ready | in_progress | blocked | done | canceled`):
      concrete, finite work deltas (verbs, e.g., `Extract Perilune engine`,
      `Spike: benchmark 60fps NN learning`) attached under the `capability`
      they build or extend. Tasks cannot contain child `capability` nodes.
      Completed (`done`) tasks under a `capability` fold out of default
      `sulion plan tree` (viewable via `sulion plan show <capability>` or
      `sulion plan tree --all`), keeping the active product tree clean over
      months of evolution.
  - optional t-shirt `size` (`s | m | l`, weighted 1 / 2 / 3 in flow metrics;
    unsized leaves count as weight 1), `blocked_reason`, `assigned_role`, and
    `superseded_by`
  - **Container vs. leaf semantics:** progress (`total_leaves`, `done_leaves`,
    `blocked_leaves`, `ready_leaves`) rolls up recursively from leaf `task`
    descendants onto parent tasks and capabilities. Adding child tasks to a
    leaf task turns it into a container automatically; only leaf `task` nodes
    are eligible for worker dispatch.
- **`plan_dependencies`:** cross-tree directed acyclic graph within a
  repository (`node_id` depends on `depends_on_id`), with cycle rejection.
- **`plan_entries`:** five canonical typed entries attached to any node, with
  per-entry `revision`, optional `rationale` and `source`, `retired_at`, and
  `superseded_by`:
  - `requirement` — user-observable capability or behavioral obligation
  - `boundary` — non-goal, invariant, rejected substitute, or constraint;
    requires `attribution` (`user_requirement`, `user_correction`, or
    `agent_proposal`)
  - `decision` — chosen design/product direction; accepts `provisional` for
    tentative choices
  - `question` — unresolved decision; `blocking` defaults to `true` (blocks
    dispatch on self and descendants until answered by a non-retired,
    non-provisional `decision` in the same repo via `answer_entry_id`)
  - `assumption` — explicit belief the plan relies on that evidence could
    invalidate
- **`plan_node_basis`:** pins `(entry_id, entry_revision)` rows that a node
  relies on. When an entry is substantively edited (bumping its revision) or
  retired, SQL flags dependent nodes `needs_review = true` automatically.
- **`plan_evidence`:** verification observations and optional references
  recorded against the node's current `revision` and ancestor revision snapshot.
- **`plan_node_diagrams`:** links registered Arconis workspaces (or specific
  canvas object IDs) directly to `node_id`.
- **`plan_attachments`:** links PTY sessions to `node_id`. Interactive terminal
  focus uses non-claiming attachments (`claimed = FALSE`); worker dispatch uses
  claimed attachments (`claimed = TRUE`, at most one active worker per leaf).
- **`plan_events` & `plan_embeddings`:** append-only audit history and semantic
  retrieval vectors keyed directly on `node_id`.

## Inherited guidance, basis staleness, and reminders

Active `boundary`, `decision`, and unanswered `question` entries inherit
downward from root to node (`requirement` and `assumption` entries live on
their owning node): `sulion plan show` and `sulion plan current` display the
full ancestor chain with those inherited entries, local entries, basis staleness
(`needs_review`), dependencies, dependents, evidence, diagrams, children,
attachments, and active worktree.

Keep user requirements and user corrections distinct from agent proposals:
record user constraints and corrections as `boundary` entries with
`--attribution user_requirement` or `--attribution user_correction`. Never
weaken a user boundary to fit implementation convenience. When an earlier
commitment changes, retire its entry (`entry retire --superseded-by <new-id>`)
or edit it substantively so dependent nodes citing it in `basis` are flagged
`needs_review`.

Every `sulion plan` CLI command surfaces a compact **Plan reminder** listing
inherited boundaries and open blocking questions for the target (or currently
attached) node, capped at 8 items with a pointer to `sulion plan show`. In
`--json` mode, stdout stays pure JSON and the reminder is emitted on stderr.
These reminders restore context at tool boundaries; reading `sulion plan show`
(or `current`) on resume remains essential.

## Agent CLI

Inside a Sulion PTY, `sulion plan` infers the repository and acting PTY
automatically. Global flags `--tenant NAME`, `--all-tenants`, and `--json`
precede the subcommand. Node arguments accept a full UUID, a unique `>=6`-char
UUID prefix, a `#N` root index, or an exact node title. Entry IDs (`entry edit`,
`entry retire`, `--answer`, `--superseded-by`, and `basis`) require full
36-char UUIDs — pass `--json` to `show` or `entry add`, or read question UUIDs
from `sulion plan questions`.

```sh
# Read & orient
sulion plan tree             # living capability skeleton + active tasks (folds done tasks)
sulion plan tree --all       # includes completed (done) task history and canceled nodes
sulion plan show #1
sulion plan current
sulion plan ready
sulion plan questions
sulion plan history

# Author nodes, hierarchy, and cross-tree dependencies
sulion plan add "Unified search" --kind capability --state draft \
  --body "Product vision..." --attach
sulion plan edit #1 --state active
sulion plan add "Query parser" --kind task --under #1 --state ready --size m --role backend \
  --body "Support prefix and quoted terms" \
  --acceptance "Parser unit tests and search integration suite pass"
sulion plan edit abcdef --state in_progress --note "Starting implementation"
sulion plan edit abcdef --state blocked --blocked-reason "Waiting on schema choice"
sulion plan move abcdef --under #2 --after start
sulion plan depend abcdef --on 123456
sulion plan depend abcdef --remove 123456

# Typed entries, basis tracking, and evidence
sulion plan entry add requirement "Sub-100ms p95 query latency" --node #1
sulion plan entry add boundary "LAN-only unless explicitly asked" --node #1 \
  --attribution user_requirement
sulion plan entry add decision "Use trigram index on title" --node #1 \
  --rationale "Fits existing Postgres deployment without extra services"
sulion plan entry add decision "Try hybrid BM25 ranking" --node #1 --provisional
sulion plan entry add question "Should archived items appear by default?" --node #1
sulion plan entry add question "Nice-to-have export format?" --node #1 --non-blocking
sulion plan entry add assumption "Index fits in shared_buffers" --node #1

sulion plan entry edit <question-uuid> --answer <decision-uuid>
sulion plan entry edit <question-uuid> --reopen
sulion plan entry retire <old-entry-uuid> --superseded-by <new-entry-uuid>

sulion plan basis abcdef <entry-uuid-1>,<entry-uuid-2>
sulion plan basis abcdef --clear
sulion plan evidence abcdef "Integration suite passed (42/42)" --ref "commit abc123"

# Interactive focus (non-claiming)
sulion plan attach #1
sulion plan detach

# Atomic multi-operation JSON patch
sulion plan patch --schema
sulion plan patch - < patch.json
```

`sulion plan add` accepts `--kind capability|task` (default `task`), `--under`,
`--state` (`draft|active|ready`, validated by kind), `--body`, `--acceptance`,
`--size`, `--role`, and `--attach`.

`sulion plan edit` accepts `--title`, `--kind` (`capability|task`), `--body`,
`--acceptance`, `--state` (`draft|active|ready|in_progress|blocked|done|canceled`,
validated by kind), `--blocked-reason`, `--size`, `--role`, `--superseded-by`,
`--revision`, and `--note`. Pass an empty string (`""`) to clear `--size`,
`--blocked-reason`, or `--role`. Pass `--revision <n>` for optimistic
concurrency.

`sulion plan patch -` reads a JSON `PlanPatchInput` from stdin and executes all
operations in a single Postgres transaction (supporting `temp_id` and
`parent_ref` on `create_node` to build whole subtrees atomically). Run
`sulion plan patch --schema` for the exact JSON Schema.

Errors follow the shared agent-CLI contract: failures print
`sulion plan: <message>` plus a `next: <command>` hint on stderr, with exit
codes `64` (usage), `65` (control socket unreachable), and `66` (request
refused by the service). Run `sulion plan help` or
`sulion plan help <command>` for local syntax and examples.

## Worktree-isolated worker dispatch

A node is **dispatchable** (`dispatchable = true`, listed by `sulion plan ready`)
when all of the following hold:

1. It is a leaf `task` node (`kind = task` with no active children; `capability`
   nodes are never dispatchable).
2. Its `state` is `ready` and no ancestor is `canceled`.
3. It has no active claimed worker attachment (`claimed = TRUE`).
4. Every node it depends on in `plan_dependencies` has `state = done`.
5. Neither the node nor any of its ancestors has an unanswered, non-retired
   blocking `question` entry.

Dispatch launches an autonomous worker (`claude`, `codex`, or `antigravity`) in
a transparently managed, isolated Git worktree bound via
`workspaces.plan_node_id`, so parallel workers never collide in the main
checkout:

```sh
# Inspect dispatchable leaves
sulion plan ready
sulion plan ready #1

# Launch isolated worktree worker
sulion plan dispatch abcdef --agent codex --role backend \
  --instructions "Run make test-rust-integration before committing"

# Monitor or interrupt workers
sulion plan workers
sulion plan workers #1
sulion plan worker status <pty-uuid>
sulion plan worker interrupt <pty-uuid>

# Cross-session agent messaging
sulion message inbox [--after <id>]
sulion message send <ROLE> "<message>"
sulion message list [--after <id>] [--tenant <NAME> | --all-tenants]

# Merge completed worktree branch, clean up worktree/branch, and mark node done
sulion plan integrate abcdef --note "Reviewed diff and verified tests"
```

When dispatched, Sulion automatically generates the worker's assignment prompt
from the node's ancestor trail, inherited boundaries/decisions/guidance, `body`,
and `acceptance`, and instructs the worker to commit cleanly on its isolated
worktree branch without merging into `main`.

`sulion plan integrate <node>` requires that no worker PTY is still live in the
node's worktree. On success, it merges the worktree branch into its target
branch, deletes the plan-managed worktree and branch, sets the `task` node's
state to `done` (folding it out of default `sulion plan tree` while preserving
history under `sulion plan show <capability>` and `sulion plan tree --all`),
and appends a `plan_integrated` event. If Git reports a merge conflict, the
merge is aborted cleanly and the worktree stays intact so the branch can be
rebased or resolved and re-integrated.

## Plan commands in the timeline

Recorded `sulion plan` shell invocations carry a **plans** operation filter,
plan badges, and dedicated metadata in turn details and hover cards. The
projection parses Bash syntax using the plan CLI grammar so quoted examples,
comments, and function declarations are not misclassified. Claude Bash calls,
Codex shell calls, and literal shell calls share the same projection. Metadata
describes the recorded invocation and never substitutes the node's live state.

## Terminal activity and naming

Published plan state and terminal activity are separate. Activity answers what
a live PTY is doing right now:

- `shell` and `starting` are derived from the PTY/agent process.
- `working`, `awaiting_prompt`, `needs_input`, `blocked`, and `unknown` are
  stored operational states.

Agent hooks and transcript lifecycle events report routine `working` /
`awaiting_prompt` transitions automatically. An agent can publish an explicit
state when more detail is needed:

```sh
sulion activity working "Implementing plan API"
sulion activity waiting --reason "Choose the migration policy"
sulion activity blocked --reason "Required service is unavailable"
sulion activity status
sulion activity clear
```

Use `waiting` only when user action is actually required. An explicit
`needs_input` or `blocked` state persists across automatic turn-complete
signals until an explicit `working` or `clear` releases it.

Agents also name their terminal once its purpose is clear, before substantial
work (without requiring permission or a plan):

```sh
sulion name "ingest batcher refactor"        # first name: session focus
sulion name "run integration tests"          # later names: current task
sulion name --focus "ingest archive rewrite" # purpose changed (drops task)
sulion name show
sulion name clear
```

The focus persists until `--focus` replaces it; repeating the focus text clears
the task. Both names belong to the conversation and never overwrite the user's
label. Navigation displays the user label first, then the focus, then the
session ID.

## Browser surfaces

Each repo has a **Plans** subsection in the sidebar showing its collapsible
`plan_nodes` tree — the living `capability` skeleton with active `task` nodes,
leaf rollup progress, and active worker indicators. Selecting a node opens its
detail workspace: hierarchy breadcrumb, inherited guidance, typed entries, basis
staleness badges, cross-tree dependencies, evidence, attached Arconis diagrams,
child nodes (including delivered `done` task history under a capability), live
worker/worktree panel, and audit history. Completed (`done`) tasks fold out of
the default tree while capabilities remain visible; showing closed items
reveals delivered task history and canceled subtrees.

The **Metrics** tab (`/api/metrics`) aggregates portfolio telemetry:
non-overlapping input, cached-input, and output token rollups from
`agent_model_usage_daily`; per-model list-price estimates; Git commit activity
with attribution; churn hotspots; and plan-flow charts (cumulative flow,
burndown, throughput, cycle time) computed from `plan_events` over leaf nodes
weighted by t-shirt size (`s=1`, `m=2`, `l=3`, unsized `=1`).

The **Overview** tab presents repos as teams and every live PTY as an engineer
card combining operational activity, attached/claimed plan node, latest
timeline output, uptime, token spend, and context remaining.

## Runtime boundary

The CLI sends typed `ControlRequest` messages over the existing PTY correlation
Unix socket. Socket handlers, REST handlers, and Plan MCP tools all call the
same Rust `plans` services backed by Postgres. Neither REST, CLI, nor MCP reads
transcript JSONL; only the ingester reads JSONL.

## Plan MCP

The Streamable HTTP connector serves `/mcp` over the same relational Plan Tree
services. All plan mutations run through the unified node model:

- **Read:** `list_repositories`, `list_plan_roots`, `get_plan_tree`,
  `read_plan_node`, `list_ready_nodes`, `list_open_questions`, `plan_history`
- **Mutate:** `create_plan_node`, `edit_plan_node`, `move_plan_node`,
  `add_plan_dependency`, `remove_plan_dependency`, `add_plan_entry`,
  `edit_plan_entry`, `retire_plan_entry`, `set_plan_basis`,
  `record_plan_evidence`, `patch_plan`
- **Arconis diagrams:** `list_repo_arconis_diagrams`,
  `register_arconis_diagram`, `attach_arconis_diagram`,
  `detach_arconis_diagram`
- **Datasets & file transfers:** `list_data_sets`, `define_data_set`,
  `delete_data_set`, `fill_data_set_items`, `read_data_set`,
  `import_data_set`, `export_data_set`, `upload_file`, `begin_file_upload`,
  `complete_file_upload`

`read_plan_node` accepts a `node` reference (UUID, unique hex prefix, `#N` root
index, or exact title) plus optional `repo`.

For multi-step atomic mutations (including creating a parent and children in
one transaction via `temp_id` and `parent_ref`), call `patch_plan`:

```json
{
  "repo": "my-product",
  "reason": "Slice search epic into vertical leaves",
  "operations": [
    {
      "op": "create_node",
      "temp_id": "search_cap",
      "kind": "capability",
      "title": "Unified search",
      "state": "draft",
      "body": "Full-text search across notes and plans."
    },
    {
      "op": "create_node",
      "parent_ref": "search_cap",
      "kind": "task",
      "title": "Trigram search API and results list",
      "state": "ready",
      "size": "m",
      "acceptance": "Search endpoint and UI return ranked matches under 100ms."
    }
  ]
}
```

### Requirements and inventory files

Select a checkout with `repo` or `workspace_id`. A dataset is a UTF-8
`*.dataset.json` document containing its schema and ordered items. The
development node reads the working copy on each call, and Git stages and
commits it through the repository's normal workflow.

From a terminal, use `sulion dataset` in the product checkout (paths are
relative to its Git root; pass `-C CHECKOUT` to target another working copy):

```bash
doc=docs/processes.dataset.json
sulion dataset list
sulion dataset define "$doc" --key process --key map \
  --field process=string --field map=string --field strategy=string \
  --allow map=World --allow map=Region --description 'strategy=Behavior at this scale'
sulion dataset schema "$doc"
sulion dataset set "$doc" process=water map=Region --row process=water map=World
sulion dataset read "$doc" --missing strategy --column map
sulion dataset set "$doc" process=water map=Region 'strategy=Follow the drainage network'
sulion dataset read "$doc" --where process=water --where map=Region
sulion dataset export "$doc" --format csv
sulion dataset import "$doc" docs/agent-updates.csv
```

On `set`, supply the full row key and only the fields to change. A bare field
name clears it; `field=` stores an empty string for a string field. Quote
arguments containing spaces. Repeat `--row` for atomic edits across multiple
rows. For conditional edits, save `read --json` output and pass it to
`set --if-unchanged`.

Read defaults to 25 rows; export includes all matching rows unless `--limit` is
passed. Both accept `--where`, `--missing`, `--column`, `--offset`, and
`--limit`. Use `sulion dataset help COMMAND` for full syntax.

Over Plan MCP, call `define_data_set` with `repo`, `path`, and `schema`, then
`fill_data_set_items` with keyed item updates (omitted fields preserve existing
values; explicit `null` clears a field; pass `expected` with keys and row
revisions to guard concurrent edits). `list_data_sets`, `read_data_set`,
`import_data_set`, `export_data_set`, and `delete_data_set` mirror the CLI
operations.

### File transfers, request limits, and OAuth

In a terminal, `sulion upload SOURCE DESTINATION` installs a local file at a
checkout-relative path (50 MiB limit; pass `-C CHECKOUT` before the source for
another working copy). Over Plan MCP, ChatGPT clients use `upload_file`, and
clients with raw file access use `begin_file_upload` -> signed `PUT` ->
`complete_file_upload`.

The frontend proxy and MCP transport enforce a 256 KiB JSON request body
ceiling; file bytes travel outside MCP. Unauthenticated `/mcp` requests return
`401` pointing to `/.well-known/oauth-protected-resource` backed by the
configured Cognito pool. Tokens must carry the `/mcp` resource URL as audience
and pass signature, issuer, owner, and revocation checks.

### Arconis diagrams

Saved Arconis workspaces are registered once per repository and attached to any
number of `plan_nodes` (either the whole diagram or specific canvas objects):

```sh
sulion plan diagram list
sulion plan diagram register saved-workspace.json   # or `register -` on stdin
sulion plan diagram attach "Architecture" --node abcdef
sulion plan diagram attach "Architecture" --node abcdef --object api_box
sulion plan diagram detach "Architecture" --node abcdef --object api_box
sulion plan diagram detach "Architecture" --node abcdef
```

`--object` accepts either a raw canvas object ID or a full Arconis deep-link
URL (`<room-url>&item=<object-id>`). Detaching from a node leaves the workspace
registered in the repository for other nodes.

Over Plan MCP, pair the Arconis and Sulion Plan connectors in the same
conversation:

1. Call `read_plan_node` to inspect target nodes and their URLs.
2. Call `list_repo_arconis_diagrams` to find reusable workspaces, or create/edit
   one in Arconis and persist it with `save_workspace` (returning
   `workspace_id`, `room_id`, and `title`).
3. Call `register_arconis_diagram` in Sulion, then `attach_arconis_diagram`
   with `node_id`, `workspace_id`, and optional `object_id` (omit or leave
   empty to attach the whole diagram). Use `detach_arconis_diagram` to remove
   a specific object link or all links for that workspace on a node.

## Related ADRs

- [ADR 0046](adrs/0046-unified-plan-tree-and-worktree-dispatch.md) — Unified
  relational Plan Tree (`plan_nodes`), five-kind entries, basis staleness, and
  worktree-isolated worker dispatch.
- [ADR 0032](adrs/0032-arconis-plan-references.md) — Arconis diagram ownership
  and cross-app navigation.
