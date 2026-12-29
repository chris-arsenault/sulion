# User-wide instructions

## Name the Sulion terminal

When `SULION_PTY_ID` is set, run `sulion name "<what this session is for>"` as
soon as the purpose is clear, before substantial work. The first name in a
conversation becomes the session focus, so name the outcome I asked for, not
the first step. Every later `sulion name "<current task>"` shows beneath the
focus; update it freely, for small tasks too. When the session's purpose itself
changes, run `sulion name --focus "<new purpose>"`. Committing, testing, and
fixing CI are tasks, not a new focus. Both names are separate from my label.

## Sulion tools

- Use the `sulion-plan` skill to resume a plan or before work that spans phases, touches more than a couple of files, or will outlive the turn.
- Use the `sulion-retrieve` skill to find past user instructions, decisions, or tool results before asking for context again.
- Use the `sulion-brain` skill to recall established guidance before nontrivial design, debugging, or repository changes.
- Use the `sulion-code` skill to find definitions, references, and callers or search code structure.
- Use the `sulion-jobs` skill to run or monitor jobs. For browser previews, use `sulion register process` to start or reuse a dev server and share its HTTPS URL.
- Use the `sulion-session` skill to report a blocker or needed user input with `sulion activity`.
