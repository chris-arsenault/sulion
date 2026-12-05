# ADR 0034 — Correlate Antigravity from the foreground CLI state

Accepted, 2026-12-05.

Sulion needs the conversation UUID displayed by each `agy` process. Several
terminals can use the same checkout. Antigravity also invokes lifecycle
hooks for child conversations, and observed child hook payloads can omit
their parent ID.

Sulion launches the native TUI and supplies a session-only title callback.
The callback reports the foreground conversation UUID and activity to the
node through the existing correlation socket. A managed launch uses Sulion's
title command for that process and keeps the user's saved settings on disk.
The ingester reads the CLI's compact transcript from the dedicated read-only
brain mount and translates it through the shared canonical event pipeline.
The private toolset images carry a checksum-verified Antigravity binary.
The entrypoint seeds it into the persistent Sulion home when needed, where
the user can update it with `agy update`.

Lifecycle hooks can report a child UUID while its parent remains on screen.
The workspace's most-recent-conversation file can report a different
terminal's UUID. The title callback identifies the TUI's selected
conversation, including during resume and while its transcript is idle.

[Google title callback](https://antigravity.google/docs/cli/title/) ·
[Observed CLI transcript and hook formats](https://github.com/rimio-ai/rimz/blob/main/docs/externals/agent-adapter/antigravity-reference.md) ·
[Sulion ingestion](../ingestion.md)
