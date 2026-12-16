# ADR 0038 — Controller launches and session ownership

Accepted, 2026-12-16. Amends 0035, 0036 and 0037.

## Context

Sulion's background work uses the same signed-in development environment
as a user. A bot's own transcript can be mistaken for user evidence when
history is searched. A conversation can move between terminals.

## Decision

The controller schedules Brain, maintenance and topic work and requests a
finite session through the existing node session protocol. The node uses
the regular PTY and agent launcher, exits with the agent and keeps Git
worktree preparation, validation and the push decision local. Brain and
maintenance report through Sulion CLI commands using the existing control
socket. Topic generation returns text and has no tools or saved conversation.

Migration 0116 provisions personal, sulion and testament. Only migrations
manage tenants. The UI launcher reserves personal ownership and background
work reserves sulion ownership before spawn. No launcher selects testament.
The tenant name lives on the session owner. Correlation still identifies the
conversation and terminal. Database triggers retain the first owner across
resumes and propagate ownership to children. New conversations with no
known owner stay out of search until associated.

Existing registered cognition sessions and descendants belong to sulion.
Other historical sessions and existing knowledge default to personal.
A plan uses its creating terminal. Knowledge and queued index work can
outlive or lack a terminal and reference a tenant's root owner.

Brain, Retrieve, Plan and Archive pass tenant scope into shared SQL
functions. Scope travels with each request as a query parameter or bind
value. Connection reuse cannot carry it into the next request. Brain jobs
explicitly select personal evidence and author personal knowledge while
their own transcripts stay in sulion. Maintenance reads that knowledge
and reports results against its running session.

## Consequences

The installation assumes trusted users who can explicitly read other
tenants. Default visibility comes from ownership. This keeps bot-specific
rules out of individual search tools and leaves harness session matching
unchanged.
