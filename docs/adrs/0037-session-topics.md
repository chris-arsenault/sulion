# ADR 0037 — Session topics for retrieval

Accepted, 2026-12-15.

## Context

A discussion can span several turns, move to another subject and return.
One terminal can host several conversations and a resumed conversation can
move to another terminal. A single paragraph per terminal loses the links
needed to inspect the relevant turns. Brain records scoped knowledge with
evidence and authority. A generated subject description carries no such
authority.

## Decision

Use the ingester’s normal file scan to confirm the committed offset equals
the observed length after both terminal closure and the last offset change
are at least 60 seconds old. A partial line or new bytes clear confirmation.
The node checks for a dead or deleted terminal and a caught-up projection.
A missing or outdated topic list constitutes pending work. A Postgres
advisory lock serializes runs, with recent closures first and failed sessions
eligible again after an hour. The Jobs panel records progress.

The node uses the same restricted, signed-in Claude Code print process as
Brain reflection and cognition. It passes bounded prompt and reply excerpts
on stdin, with tools and session persistence disabled. Each batch covers up
to 100 main turns and carries the previous subject so a range can continue.
The model supplies only subjects and start positions. Sulion validates the
boundaries, derives the ranges and turn IDs, checks freshness again and
replaces the session’s topics atomically.

Retrieval embeds each short description with its existing local client. Search
checks the current PTY, EOF confirmation, timeline generation and revision.
It groups matching ranges before pagination. The original turns remain the
source for claims about the work.

## Consequences

A browser disconnect cannot trigger indexing. A terminal upgrade or resume
can interrupt a run without publishing a stale result. The same worker
covers older conversations when the ingester can still confirm their files.
Missing transcripts and conversations without a terminal association lack
this signal. Existing transcript search remains available while indexing
catches up. The summaries consume subscription capacity and may miss
details outside the excerpts.

An immediate exit handler could race transcript writes or miss closures
during a restart. Storing these descriptions as Brain memories would mix
generated navigation text with durable knowledge.
