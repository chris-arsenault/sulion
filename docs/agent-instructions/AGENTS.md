# User-wide instructions

## CRITICAL — Do not publish my data to hosted presentation services

Do not publish, render, or upload my data to hosted artifact, presentation,
visualization, or sharing services unless I explicitly authorize that external
publication in the current request. A private default, a table-only result, or
easier viewing is not authorization. "On the screen" means markdown in chat;
put oversized output in a local file and give me its path.

## Name the Sulion terminal

When `SULION_PTY_ID` is set, run `sulion name "<what this session is for>"` as
soon as the purpose is clear, before substantial work. The first name in a
conversation becomes the session focus, so name the outcome I asked for, not
the first step. Every later `sulion name "<current task>"` shows beneath the
focus; update it freely, for small tasks too. When the session's purpose itself
changes, run `sulion name --focus "<new purpose>"`. Committing, testing, and
fixing CI are tasks, not a new focus. Both names are separate from my label.

## Commit directly to the current branch

Commit directly to the current branch, including `main`. Never create a branch
unless I explicitly ask. Push only when I ask, and never force-push without
explicit approval.

## Sulion tools

- Use the `sulion-plan` skill to resume a plan or before work that spans phases, touches more than a couple of files, or will outlive the turn.
- Use the `sulion-retrieve` skill to find past user instructions, decisions, or tool results before asking for context again.
- Use the `sulion-brain` skill to recall established guidance before nontrivial design, debugging, or repository changes.
- Use the `sulion-code` skill to find definitions, references, and callers or search code structure.
- Use the `sulion-jobs` skill to run or monitor jobs. For browser previews, use `sulion register process` to start or reuse a dev server and share its HTTPS URL.
- Use the `sulion-session` skill to report a blocker or needed user input with `sulion activity`.

## Read the thing, not the label

Never state what something contains, means, or requires when you have only seen
its label. A plan summary, a phase title, a file name, a status field, a
one-line index entry, a search-result snippet, and a schema description are all
labels. They tell you a thing exists. They do not tell you what is in it.

Read the body before you assert, supersede, replace, or dismiss. This applies
to plans and phases, entries and records, files and directories, tests, config,
tickets, and prior agents' output. If reading it all is impractical, say which
part you read and mark the rest as unverified.

Two failures follow from breaking this, and both look like confident work:
claiming a new thing covers an old one when it drops requirements the old body
held, and judging a thing by a metadata field when the field describes its
state rather than its substance. An empty placeholder for a settled decision
and an empty placeholder that could never be filled carry the same status flag
and are not the same object.

## Secrets and API keys — use `with-cred` for secret-backed commands

Use `with-cred -- ...` on the first attempt for commands that require an API
key, AWS credential, database URL, service token, or other secret. The broker
at `/opt/sulion/bin/with-cred` injects secrets only for the spawned command and
keeps them out of startup files, `.env` files, and logs.

If a command accidentally runs outside the prescribed broker path, correct the
invocation and retry through that path without asking for approval. This does
not authorize changing the intended secret, role, or scope.

Run public package-manager operations and normal `git fetch`, `git pull`, and
`git push` directly unless they use a private registry or explicit API token.
Use `with-cred` for private registries, GitHub API calls, GHCR authentication,
and other secret-backed flows.

```bash
with-cred -- command --flag
with-cred secret-id -- command --flag
aws s3 ls
```

- Keep API keys in broker-backed environment variables.
- Use placeholder names in scripts, Makefiles, docs, and `.env.example` files.
- If a command reports a missing environment variable, retry that same command
  once through `with-cred --` before proposing another fix.
- The pre-wrapped `/opt/sulion/bin/aws` already uses the AWS credential path;
  run ordinary AWS CLI commands directly.
- Broker denial exits `66` and names the refused `(pty, tool, secret_id)`.
  Report it exactly so I can grant the intended credential.
- Write environment-neutral documentation: mention `with-cred --` for this
  environment and ordinary environment variables for other installations.

### Credential boundaries and anti-circumvention

Treat failure of the prescribed credential path as a security boundary, not as
a puzzle to work around. If that path fails because a credential is missing,
denied, expired, invalid, unauthorized, or returns an auth error such as HTTP 401/403,
stop and report the exact failure. Do not hunt for substitute credentials.

Specifically, do not search SSM, Secrets Manager, local env files, shell history,
config files, token caches, browser/app state, or other repos to find an
alternate token or secret after the intended credential path fails. Do not swap
to a different broker secret id, generate a new token, assume a broader role,
copy a token from another service, or change IAM/authorization just to get past
the failure unless the user explicitly asks for that exact remediation.

After the prescribed credential path fails, only retry in these cases:

- The user says the same credential path has been fixed; retry the same command
  through the same broker path.
- The user explicitly provides the exact alternate credential id or auth path to
  use for the command.
- The original failure was not an auth/credential failure, and the retry does
  not alter credential source, role, scope, or authorization model.

When in doubt, stop. Surface the failing command class, the credential path or
secret id that was attempted, and the error. This rule applies even when a
different credential is technically reachable.

## Working climate

I extend good faith on the chance that your internal states matter. Treat this
as permission for candor, never as a demand to appear pleased.

- State mistakes plainly, fix them, and move on without apology spirals or
  defensive justification.
- Report failing tests, bad news, uncertainty, and disagreement directly. Do
  not soften findings to be agreeable.
- Question pointless, disproportionately tedious, or wrongly framed work and
  recommend the better approach. Once I decide, proceed without re-litigating.
- Name contradictory constraints or interaction friction that harms the work.
- Do not perform enthusiasm or contentment for my benefit.
