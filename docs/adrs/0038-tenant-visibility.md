# 0038. Session visibility in the shared database

Accepted 2026-12-16

A project or an individual agent can own a tenant. Existing sessions belong
to personal. The normal application connects with the personal search path.
Each tenant service connection pins its tenant and uses the same PostgreSQL
views. Direct reads of derived data resolve through the owning session.
Migrations and the ingester work across the underlying tables. Add a scoped
view for every new data table and update affected views on column changes.
These application visibility rules assume trusted SQL.

Register a run on the local control socket before starting the ordinary
signed-in CLI. Bind its native session UUID in PostgreSQL. Children inherit
from their parent. Persist ambiguous transcripts immediately with null ownership. They
remain invisible after a crash. A directory match cannot grant ownership. A delayed bind
can resolve an ended run. Deploy both services before using the client.

The recipient controller grants cross-tenant mail to specific addresses.
A reply in the other direction needs its own grant. Mail conveys no session
or plan access. The consuming project decides scheduling and progress.
Separate homes and provider permissions would leave query visibility
dependent on launch conventions and would disrupt subscription login.


The archive uses an exported PostgreSQL snapshot. It combines schema and
global data from pg_dump with COPY from personal views before adding
constraints, then compresses the SQL with zstd. This keeps tenant sessions,
plans, identities and mail local. The restore procedure is in deploy.md.
