---
name: sulion-plan
description: Create, resume, edit, track, or dispatch work in a Sulion Plan Tree (nodes, guidance entries, dependencies, evidence, diagrams, and worktree workers) through the CLI or Plan MCP.
---

# Sulion Plan Tree

In a Sulion terminal, start with `sulion plan help` and `sulion plan current`.
If no node is attached, run `sulion plan tree` (add `--all` for closed/canceled
nodes), `sulion plan ready`, or `sulion plan questions` to orient. Node
arguments accept a UUID, unique `>=6`-char UUID prefix, `#N` root index, or
exact title. Use `sulion plan help <command>` for exact local syntax.

Read the full node (`sulion plan show [node]`), including inherited ancestor
entries, basis staleness (`needs_review`), dependencies, and children before
editing, starting work, or adapting to contradictory evidence.

- **Attach & focus:** `attach <node>` focuses this terminal interactively
  (non-claiming; never steals a worker's claimed attachment). `detach` clears it.
- **Create & edit nodes:** `add <title>` creates a root node; pass `--under
  <node>` for a child (`--state draft|ready`, `--body`, `--acceptance`,
  `--size s|m|l`, `--role`, `--attach`). Adding children turns a leaf into a
  container whose progress rolls up from its subtree. Use `edit [node]` for
  field updates, state (`draft|ready|in_progress|blocked|done|canceled`),
  `--blocked-reason`, `--superseded-by`, `--revision`, and `--note`.
- **Structure & dependencies:** `move <node> [--under <parent|root>] [--after
  <sibling|start>]` reparents or reorders (cycle-checked). `depend <node> --on
  <other>` / `--remove <other>` manages cross-tree acyclic dependencies.
- **Guidance entries:** `entry add <kind> <text>` adds `requirement`,
  `boundary` (requires `--attribution user_requirement|user_correction|agent_proposal`),
  `decision` (optional `--provisional`), `question` (blocking by default;
  `--non-blocking` for informational), or `assumption`. Active `boundary`,
  `decision`, and unanswered `question` entries inherit downward from ancestors.
  Keep user requirements and corrections distinct from agent proposals. Entry
  IDs require full 36-char UUIDs (use `--json` with `show`/`entry add`, or read
  question UUIDs from `questions`). Use `entry edit <entry-uuid>` to update
  fields, `--answer <decision-uuid>` (non-retired, non-provisional decision) to
  settle a question, or `--reopen`. Use `entry retire <entry-uuid>
  [--superseded-by <uuid>]` to retire.
- **Basis & evidence:** `basis <node> <entry-uuid>[,...]` (or `--clear`) pins
  entry revisions so edits or retirements automatically flag `needs_review`.
  `evidence [node] <observation> [--ref <text>]` records verification against
  current node and ancestor revisions.
- **Atomic patches:** inspect `sulion plan patch --schema` and pipe a JSON
  `PlanPatchInput` to `sulion plan patch -` when multiple edits (or a new
  subtree using `temp_id`/`parent_ref`) must commit together.
- **Diagrams:** `diagram list`, `diagram register <file|->`, `diagram attach
  <title-or-room-url> [--node <node>] [--object <id-or-url>]`, and `diagram
  detach` link saved Arconis workspaces or canvas objects to nodes.
- **Worktree worker dispatch:** `ready [root]` lists dispatchable leaf nodes
  (`state=ready`, unclaimed, dependencies `done`, no open blocking questions).
  `dispatch <node> --agent <claude|codex|antigravity> [--role <role>]
  [--instructions <text>]` launches an isolated worktree worker. Track with
  `workers [root]` and `worker status|interrupt <pty-id>`. Land a completed
  worker's branch, clean up its worktree, and mark the node `done` with
  `integrate <node> [--note <text>]`.

With Plan MCP, use `list_plan_roots`, `get_plan_tree`, `read_plan_node`,
`list_ready_nodes`, `list_open_questions`, and `plan_history` to read;
`create_plan_node`, `edit_plan_node`, `move_plan_node`, `add_plan_dependency`,
`remove_plan_dependency`, `add_plan_entry`, `edit_plan_entry`,
`retire_plan_entry`, `set_plan_basis`, `record_plan_evidence`, and `patch_plan`
to mutate; and `*_arconis_diagram` tools to manage diagrams.
