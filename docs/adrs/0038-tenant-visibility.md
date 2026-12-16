# 0038. Session visibility in the shared database

Accepted 2026-12-16

A project or an individual agent can own a tenant. Existing sessions belong
to personal. The normal application connects with the personal search path.
Direct reads of derived data resolve through the owning session.
Migrations and the ingester work across the underlying tables. Add a scoped
view for every new data table and update affected views on column changes.
These application visibility rules assume trusted SQL.

Normal Brain reflection and Retrieve indexing and search use the personal
views. CLI commands do not automatically switch to the calling agent's tenant.
There is no external tenant registration, messaging or launch interface.

The database retains ownership and run records created under migration 0114.
If any external run exists, even a finished one, new uncorrelated Claude and
Codex sessions remain unclaimed until a terminal or parent supplies ownership.
Unclaimed transcripts stay out of personal queries.

Built-in Brain and maintenance jobs register new transcripts in the
`sulion` tenant before launch. Their tools still work on the operator's data.
The job list shows the registration and results for each visible job.
Maintenance alerts reference the run and worktree. Bot transcripts and
their subagents stay out of personal history. Existing sessions keep their
original ownership. Topic summaries already run without saving transcripts.

Normal transcript export reads the personal views. The native PostgreSQL
disaster recovery dump covers durable records for every tenant, including
plans, mail and session ownership. It omits rebuildable rows and retains the
table definitions needed to restore the views. See deploy.md for recovery.
