# ADR 0041 — Carry unfinished phases between plans

Accepted, 2026-12-18. Extends [0040](0040-project-phase-assignments.md).

Assignments, session attempts and evidence refer to a phase by ID. Copying
unfinished work into a new sprint would give it another ID and leave the
old assignment eligible for dispatch. Keeping every sprint active would
count all deferred assignments toward the ready backlog.

`sulion plan rollover` moves the selected phases and their authored details
in one transaction. It locks both plans in ID order, checks for live workers
and validates references on both sides. Each plan records the transfer.
Session attachments retain their original plan and phase IDs. Evidence
keeps the plan ID associated with its original revision.

A paused plan holds deferred work with its roles intact. The existing
scheduler and velocity query already select ready work from active plans.
The project decides what to carry forward and when to close each plan.
