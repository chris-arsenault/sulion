# ADR 0042 — Project direction across plans

Accepted, 2026-12-18. Extends [0039](0039-project-sessions.md) and [0040](0040-project-phase-assignments.md).

A team can finish several plans while pursuing one goal. Storing that goal
in each plan would require copying and reconciling edits on rollover.
A permanent active plan would also appear among dispatchable sprints.

Migration 0119 stores revisions keyed by tenant root, repository and revision
number. Each row retains its author through the existing session owner.
A project session can publish against the revision it read. Concurrent
edits to the same revision cannot both succeed. A review can keep the
current document or replace it in the same write. The project owns the
content, editorial roles and review cadence.

For planning, the last 50 ended sessions can cover much less than a review
period and exclude independent work from ticket throughput. An explicit
time window on project velocity measures all session time by role using
existing terminal timestamps. The calling project decides how to budget it.
