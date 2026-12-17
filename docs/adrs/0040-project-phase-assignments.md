# ADR 0040 — Project assignments on plan phases

Accepted, 2026-12-17. Amends [0039](0039-project-sessions.md).

A project scheduler must be able to recover after losing a launch response.
A separate queue would duplicate phase status and require reconciliation.
Migration 0118 stores the assigned role on the phase and the originating
phase on the session's plan attachment. Session ownership stays independent
of plan history.

Within a project session, `sulion plan phase assign 1 engine` makes phase 1
pending for the engine role. The scheduler reads pending and in-progress
assignments, live sessions and the last 50 ended sessions through
`sulion project --tenant testament list testament`. A launch can include
the returned `phase_id` in its JSON input.

Before starting the shell, Sulion checks the tenant, repository and role,
attaches the plan and claims the pending phase in one transaction. A second
launch cannot claim it again. The worker records its outcome through
`sulion plan phase set`. A phase with a live worker cannot be reassigned.
After an interrupted run, another session can explicitly reassign the phase.

Project status includes up to 24 recent operations, newest first. The
calling project decides when to launch or interrupt a worker.

`sulion project velocity REPO` uses the same tenant and repository scope
and session window as `project list`. It returns JSON keyed by role with
`completed`, `busy_seconds`, `completed_per_busy_hour` and `ready`.
Only ended sessions with a phase contribute time. All attempts count
toward time spent, and only the latest attempt receives credit for a
completed phase. A role with pending work but no measured time has a null
rate. The caller sets staffing, planning horizons and backlog targets.
