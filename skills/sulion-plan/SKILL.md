---
name: sulion-plan
description: Create, resume, edit, review, or track a published Sulion plan and its phases, decisions, or sub-plans through the CLI or Plan MCP.
---

# Sulion plans

In a Sulion terminal, start with `sulion plan help` and `sulion plan current`.
If no plan is attached, use `list` and `show` to find and read an existing plan.
Use `attach "Plan title"` to resume it in this terminal. Use `start` with at
least one `--phase` when the task calls for a new published plan. Add
`--all-pending` for a draft. Use `sulion plan help <command>` for local syntax.

Read the full relevant phases, entries, and inherited guidance before editing,
starting or resuming a phase, or adapting to contradictory evidence. Keep the
summary brief and put implementation detail and evidence with the relevant
phases. Use the displayed phase and entry numbers.

- Set progress and notes with `phase set`. Edit authored phase fields with
  `phase edit` and individual entries with `entry set`. Preserve decisions,
  unanswered questions, and other fields outside the requested change. For
  hypotheses, keep the goal, proposed test, and evidence together.
- Write concise guidance with `--outcome`, `--boundary 'source|text'`,
  `--principle`, and `--assumption` on `start`, `branch`, or `update`. Use
  `requirement`, `correction`, or `proposal` as the boundary source. An update
  replaces each supplied list. Retain applicable items when adding a correction.
  Revise the affected phases against that correction and the live ancestor guidance.
- Use `patch` for edits that must commit together. Separate ordinary edit
  commands with `--`, or use `patch -` with one shell-quoted edit per line.
  Numbers follow the order at each edit. Reread the plan after the batch.
- Move unfinished phases with `rollover --to "Next sprint" --phases 2,5`.
  Use a paused plan to defer work. Reread the source as numbers change.
- If a blocked phase needs a prerequisite with its own phases, record the
  blocker and use `branch 'Prerequisite' --from 2 --phase 'Verify the fix'`.
  Repeat `--from` to cover a span. `tree` shows the hierarchy. `return
  --completed` reattaches the parent and clears blocked anchors after the
  prerequisite is complete. Close a root plan when its work is complete.
- Before handing off a substantive design, use `review` where available.
  Trace the affected phases through real entry points, owners, and callers.
  Record the chosen design and rationale in Technical details and reread the summary.

With Plan MCP, select by title and repository. Use `read_plan` for numbered
entries and phases and enable review for design review. Pass ordinary edit
commands as strings in `patch_plan.edits` when they must commit together.
