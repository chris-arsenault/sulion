# User-wide agent instructions

Templates for the user-level instruction files loaded by coding agents in
sulion PTYs. They are kept deliberately short: the `with-cred` broker usage and
a few general working rules.

| File | Install to | Agent |
| ---- | ---- | ---- |
| [`CLAUDE.md`](CLAUDE.md) | `~/.claude/CLAUDE.md` | Claude Code |
| [`AGENTS.md`](AGENTS.md) | `~/.codex/AGENTS.md` | Codex / Fugu |
| [`ANTIGRAVITY.md`](ANTIGRAVITY.md) | `~/.gemini/AGENTS.md` | Antigravity CLI |

## Installing

These tracked templates are the maintained source. Copy the appropriate file
to its install path after editing it, then require a byte-identical `diff`
between the template and live file. Every template includes terminal naming.
The Codex and Claude templates also carry the general working rules, with
client-specific wording for Claude's Artifact tool and Codex's broker retry.

These files guide agent behavior; they are not a client-side enforcement
boundary. Restrictions that require a guarantee also belong in tool
permissions, hooks, or the surrounding runtime.

The templates are written in the first person — "I" and "me" refer to you, the
adopting user, since these files speak to the agent in your voice. Adjust any
section that doesn't match how you work; the `with-cred` section is the
environment-load-bearing part.

## Sulion tool skills

The [skills directory](../../skills/) contains the maintained copies. Each
agent discovers the skills from its user directory and loads the instructions
when the corresponding tool workflow applies.

| Agent | User skills directory |
| ----- | --------------------- |
| Codex | `~/.codex/skills/` |
| Claude Code | `~/.claude/skills/` |
| Antigravity CLI | `~/.gemini/antigravity-cli/skills/` |

From the repository root, copy or refresh the skill directories together.

```bash
for target in "${CODEX_HOME:-$HOME/.codex}/skills" "$HOME/.claude/skills" "$HOME/.gemini/antigravity-cli/skills"; do
  mkdir -p -- "$target"
  cp -R -- skills/sulion-*/ "$target/"
done
```

## Section guide

- **Name the Sulion terminal** — names what each session is for, then its
  current task.
- **Commit directly to the current branch** — includes `main`. Create branches
  and push only when asked.
- **No hosted presentation publishing** — keeps user data local unless the
  current request explicitly authorizes external publication.
- **Read the thing, not the label** — read a body before asserting what it
  contains.
- **Secrets via `with-cred`** — brokered, single-command secret injection; see
  [docs/secrets.md](../secrets.md) for the trust boundary.
- **Credential boundaries** — auth failures are a stop-and-report boundary,
  never a prompt to hunt for substitute credentials.
- **Working climate** — candor, plain mistakes, no performed enthusiasm.
