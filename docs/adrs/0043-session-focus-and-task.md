# ADR 0043 — Session focus and current task

Accepted, 2026-12-20.

## Context

Agents had one name per terminal and instructions to update it whenever the
task changed. A session for adding tutorial flags ended up named "commit and
push", so the list no longer said what each session was for.

## Decision

Store two agent names. The first `sulion name` in a conversation sets the
focus, kept in `agent_label`. Later calls set `agent_task`. Only
`sulion name --focus` replaces an existing focus. The user label still takes
priority over the focus, and the task appears beneath the primary name.

Both names belong to the conversation. Correlating a different conversation
with the terminal clears them, and resuming a conversation in another terminal
carries them over.

## Alternatives

- **Instructions alone.** Asking agents to keep one name stable relies on every
  agent distinguishing a new task from a new purpose, and sessions already
  running keep their old instructions.
- **A separate `sulion task` command.** Agents that keep calling `sulion name`
  for each step would still overwrite the focus.
- **The activity summary.** Automatic working and idle reports overwrite it.

## Consequences

Frequent renaming is harmless. A session that opens with a trivial request
keeps that focus until the agent uses `--focus` or the user sets a label. Names
set before this change become the focus of their running sessions.
