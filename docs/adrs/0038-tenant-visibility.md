# 0038. Session visibility in the shared database

Accepted 2026-12-16

A project or an individual agent can own a tenant. Existing sessions belong
to personal. The normal application connects with the personal search path.
Plans use a connection pool pinned to their tenant. Mail and run requests
set the tenant for one transaction and use the same scoped PostgreSQL views.
Direct reads of derived data resolve through the owning session.
Migrations and the ingester work across the underlying tables. Add a scoped
view for every new data table and update affected views on column changes.
These application visibility rules assume trusted SQL.

Register a run on the local control socket before starting the ordinary
signed-in CLI. Dispatch runs outside personal terminals because an inherited
SessionStart hook could claim the UUID first.

After the first registered run, a newly ingested Claude or
Codex transcript starts with null ownership unless Sulion already knows
its owner. The existing terminal correlation, registered run or parent
session supplies that owner. A delayed bind can resolve an ended run.
A standalone session without any of those links stays out of personal
history. Existing history is unchanged.

Normal Brain reflection and Retrieve indexing and search use the personal
views. The tenant control channel has no separate search or recall API.
Deploy the database and services together before running autonomous work.

Built-in Brain and maintenance jobs register new transcripts in the
`sulion` tenant before launch. Their tools still work on the operator's data.
The job list shows the registration and results for each visible job.
Maintenance alerts reference the run and worktree. Bot transcripts and
their subagents stay out of personal history. Existing sessions keep their
original ownership. Topic summaries already run without saving transcripts.

The recipient controller grants cross-tenant mail to specific addresses.
A reply in the other direction needs its own grant. Mail conveys no session
or plan access. The consuming project decides scheduling and progress.
Separate homes and provider permissions would leave query visibility
dependent on launch conventions and would disrupt subscription login.

Normal transcript export reads the personal views. The native PostgreSQL
disaster recovery dump covers durable records for every tenant, including
plans, mail and session ownership. It omits rebuildable rows and retains the
table definitions needed to restore the views. See deploy.md for recovery.
