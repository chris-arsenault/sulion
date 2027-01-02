# 0046. Unified relational Plan Tree and worktree-isolated worker dispatch

Accepted 2027-01-01; amended 2027-01-02 (`0126_plan_node_kind.sql`: `capability` vs. `task` node kind). Supersedes [0014](0014-published-plans-and-branch-plans.md), [0031](0031-revisioned-plan-authoring.md), [0033](0033-plan-cli-revision-defaults.md), [0040](0040-project-phase-assignments.md), [0041](0041-plan-rollover.md), and [0042](0042-project-vision.md); amends [0039](0039-project-sessions.md) (retaining `agent_messages` and `session_owners.project_role`).

## Context

Planning state fragmented across four overlapping models: `plans` and `plan_phases`
with immutable `plan_branch_anchors`, an embedded `authoring` JSONB document with
eight entry kinds and dual operational/authoring revisions, role-based `project`
launches and rollover verbs, and a separate `project_vision_revisions` table for
long-lived product direction. Every surface had to reconcile relational rows with
JSONB blobs, rollover copied phases across plans because parentage was fixed, and
dispatched workers shared the repository's main checkout.

## Decision

Replace the fragmented schema with one canonical relational Plan Tree and zero
ongoing compatibility mappers. Migration `0125_unified_plan_tree.sql` performs a
one-time migration of existing plans, phases, branches, authored entries,
evidence, diagram links, attachments, events, embeddings, and vision documents
into the new tables and drops the legacy tables.

### Unified Plan Tree (`plan_nodes`)

Every planning artifact — product vision, epic, feature plan, sub-plan, or
executable task — is a row in `plan_nodes`:

- Multiple named root nodes (`parent_id IS NULL`) per repository, arbitrary depth,
  and mutable `parent_id` (enabling reparenting and drag-reordering without
  rollover hacks).
- Per-node optimistic concurrency via a single `revision` counter and one
  canonical `state`: `draft | ready | in_progress | blocked | done | canceled`.
- Uncapped Markdown `body` and `acceptance`, optional `size` (`s | m | l`),
  `blocked_reason`, `assigned_role`, `superseded_by`, and `owner_id` preserving
  tenant visibility through `visible_plan_nodes(scope)`.
- **Container vs. leaf semantics:** a node with children is a container whose
  progress rolls up from its subtree; only leaf nodes are eligible for worker
  dispatch. Adding children converts a leaf into a container naturally.

### Cross-tree dependencies, inherited guidance, and per-node attachments

- **`plan_dependencies`:** a cross-tree directed acyclic graph within a
  repository (`node_id` depends on `depends_on_id`), replacing phase-local
  JSONB arrays.
- **`plan_entries`:** five canonical entry kinds (`requirement`, `boundary`,
  `decision`, `question`, `assumption`) stored relationally on any node with
  per-entry `revision`, `attribution`, `provisional`, `blocking`,
  `answer_entry_id`, `retired_at`, and `superseded_by`. Guidance is inherited
  downward by walking ancestors from root to node.
- **`plan_node_basis`:** links a node to the `(entry_id, entry_revision)` rows it
  depends on so stale basis (`entry.revision > basis.entry_revision` or
  `entry.retired_at IS NOT NULL`) is detected directly in SQL without loading
  JSONB blobs.
- **`plan_evidence`, `plan_node_diagrams`, `plan_attachments`, `plan_events`,
  `plan_embeddings`:** all keyed directly on `node_id` instead of dual
  `(plan_id, phase_id)` columns. `plan_turn_provenance(target_node)` walks the
  subtree recursively.

### Worktree-isolated worker dispatch

Dispatch (`sulion plan dispatch`, `workers`, `integrate`) launches workers across
`claude`, `codex`, and `antigravity` directly against a leaf `plan_nodes` row:

- A claimed attachment (`plan_attachments.claimed = TRUE`) enforces at most one
  active worker per leaf node and binds the worker's PTY and workspace.
- Each dispatched worker runs in a transparently managed, isolated Git worktree
  linked via `workspaces.plan_node_id`, so parallel workers never collide in the
  main checkout.
- `sulion plan integrate` merges or lands a completed worker's branch and
  automatically cleans up the plan-managed worktree once integrated or canceled.

## Alternatives and consequences

Keeping a dual-write or compatibility view layer over `plans` and `plan_phases`
would preserve the exact split-brain complexity this change eliminates. A
single-step relational replacement with a one-time migration keeps one data model
across Postgres, Rust services, CLI, MCP, Brain, retrieval, and the browser.

Moving from eight entry kinds to five folds `principle` into `boundary`,
`hypothesis` into `assumption`, and `example` into `requirement` while preserving
existing rationale, test/result notes, and generalizations during migration.
Existing `plans.id` and `plan_phases.id` UUIDs are preserved as `plan_nodes.id`
so external references, Brain evidence, and event IDs remain valid.

Because parentage is mutable, the service must check for cycles on reparenting
and compute subtree rollups with recursive CTEs. In return, rollover, branch
anchors, dual revisions, and standalone vision revisions disappear completely.

## Amendment (2027-01-02): `capability` vs. `task` separation (`0126_plan_node_kind.sql`)

An undifferentiated node kind blurred durable product subsystems (which stay
open and evolve over months) with finite executable work deltas (which close to
`done` and fold away once delivered). Migration `0126_plan_node_kind.sql` adds
an explicit `kind` column (`capability | task`, default `task`) on `plan_nodes`
and the `active` state for capabilities, preserving the single unified table
while enforcing clean product-tree semantics:

- **`capability` nodes** (`draft | active | canceled`) model durable product
  subsystems/features (nouns), hold living specs (`body`) and guidance entries,
  may contain child `capability` and `task` nodes, never close to `done`, are
  never dispatchable, and remain visible in default `sulion plan tree`.
- **`task` nodes** (`draft | ready | in_progress | blocked | done | canceled`)
  model finite work deltas (verbs) under their owning capability, cannot
  contain child `capability` nodes, are the only dispatchable leaves
  (`sulion plan ready` / `dispatch` / `integrate`), and fold out of default
  `sulion plan tree` once `done` (remaining accessible via
  `sulion plan show <capability>` and `sulion plan tree --all`).
