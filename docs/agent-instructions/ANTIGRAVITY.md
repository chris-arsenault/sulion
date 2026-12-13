# User-wide instructions

## Name the Sulion terminal

When `SULION_PTY_ID` is set, run `sulion name "<short task description>"` as soon
as the task is clear, before substantial work. Name small tasks too and update
the name when the task changes. The agent name is separate from the user label.

## Sulion tools

- Use the `sulion-plan` skill to resume a plan or before work that spans phases, touches more than a couple of files, or will outlive the turn.
- Use the `sulion-retrieve` skill to find past user instructions, decisions, or tool results before asking for context again.
- Use the `sulion-brain` skill to recall established guidance before nontrivial design, debugging, or repository changes.
- Use the `sulion-code` skill to find definitions, references, and callers or search code structure.
- Use the `sulion-session` skill to report a blocker or needed user input with `sulion activity`.
