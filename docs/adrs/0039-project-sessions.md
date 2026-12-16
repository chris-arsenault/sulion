# ADR 0039 — Project sessions and role messages

Accepted, 2026-12-16. Amends [0038](0038-controller-sessions-and-ownership.md).

## Context

A local project needs to request a single assignment, watch its progress and
leave messages for later invocations of the same team. Its caller may run
outside a terminal. The project owns scheduling and progress supervision.

## Decision

The Sulion CLI uses the existing local socket. In a split installation the
node forwards project requests over its paired controller connection. The
controller assigns the tenant and role before normal session creation. Only
the Testament tenant currently accepts project launches. Browser launches
remain personal and internal bots stay in the Sulion tenant.

A project runs in the named repository's main checkout with the signed-in
Claude Sonnet or Codex Astra launcher. The terminal exits with the agent.
The caller gets the PTY ID and can read its state, activity, latest turn
and correlated conversation ID, or send a foreground interrupt.

Migration 0117 adds the role to the session owner and stores messages by
sender and repository. The sender's owner determines visibility. Inboxes
match the recipient role across invocations. Read overrides use the usual
tenant selection. Brain recall and Retrieve receive the same selection
through the node gateway.

## Local CLI

The caller needs access to the Sulion socket. Launch reads JSON on stdin
and returns an object with an id field. Subsequent commands use that ID.

```sh
sulion project --tenant testament launch testament <<'JSON'
{"agent":"codex","role":"engine","instructions":"Follow the engine skill.","assignment":"Review input handling."}
JSON
sulion project --tenant testament status "$id"
sulion project --tenant testament interrupt "$id"
sulion project --tenant testament messages testament --after 0
```

The agent field accepts `claude` or `codex`. Inside a session, the CLI
defaults to its own tenant. Conversation and inbox reads return the most
recent 100 messages in chronological order. Pass `--after ID` to read the
next 100, starting with zero for the first page.

```sh
sulion message send engine "The input map changed. Check controller bindings."
sulion message inbox
sulion message list --after 0
```
