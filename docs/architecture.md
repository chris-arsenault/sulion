# Architecture

Current shipped shape of sulion, as it runs today. The reasons behind each
shape, with the alternatives that were rejected, live in the
[architecture decision records](adrs/README.md).

Pointers into the code are the source of truth. This doc exists to orient a reader before they open `backend/src/` or `frontend/src/`.

## Shape

Sulion has a durable control plane and a machine-local development runtime.
TrueNAS runs the API/control process, frontend, broker, and retrieval. The
dedicated deployment runs `sulion-node`, `sulion-ingester`, and code
intelligence as separate processes. The portable standalone role can still run
the ownership logic through an in-process loopback node for TrueNAS and
generic-Linux rollback.

Shells do not live in the node process: the **devenv server**
(`sulion-devenv`, `backend/src/devenv/`) owns the PTY masters and the shadow
emulators, and dials the node over a unix socket on the shared run volume. On
the dedicated host it runs as a label-owned container the node launches and
adopts — never a compose service — so recreating `sulion-node` leaves every
shell running and the devenv redials the new node. Where there is no Docker
daemon (e2e, loopback standalone), the same binary runs as a supervised child
process of the node: one PTY implementation, one wire protocol, no survival
promise. See [PTY lifetime and toolset upgrades](#pty-lifetime-and-toolset-upgrades).

```
PTY shell ──► devenv shadow ──► node ──► node protocol ──► control WS ──► xterm.js
           └► JSONL file ──► node ingester ──► Postgres ──► timeline pane

browser UI ──► frontend ──► control API ──► typed node operations
          └──► /broker/* ──► secret broker ──► sulion_broker Postgres

PTY helpers ──► retrieval/node-local code-intel/dedicated-host Docker
```

The public browser path is `sulion.services.ahara.io` → shared Ahara ALB/WAF →
EC2 nginx → WireGuard → the TrueNAS-published frontend port. The frontend
container remains the same-origin boundary for static assets, `/api`, `/ws`,
`/broker`, and `/retrieval`; it is not split onto CloudFront.

The development-node channel is not on that path. The frontend returns 404 for
`/ws/nodes`; nodes reach the backend directly on a LAN-bound port that no
upstream registration references, and the control plane refuses node sockets
originating outside the node LAN. A node's
identity key plus one operator approval is its entire bootstrap: the control
plane forwards the credentials it needs over that channel, so a node holds no
secret before it is approved. See [node-protocol.md](node-protocol.md).

The live pane shows "now." All review happens in the structured timeline, sourced from the ingested transcript, not the terminal buffer.

The broker exists to keep secret storage and unlock state out of the PTY runtime and out of the main backend. General app data lives in the main `sulion` database; encrypted secret bundles and grant state live in the separate `sulion_broker` database.

The backend is the only service that runs migrations for the main `sulion`
database. Retrieval and code-intelligence containers start their processes,
connect to Postgres, and wait in-app until the backend-owned migration set is
recorded as successful before binding their service loops.

## Session model

Two runtime layers plus one organizational layer.

**Meta-repository** — a named set of existing repositories with one
primary repository. It changes navigation and new-session scope without moving
checkouts. A repository belongs to at most one meta-repository.

**PTY session** — a long-lived shell process on the server. It targets one
primary repository and may retain a meta-repository identity for navigation.
It survives client disconnect. Its lifetime across releases depends on the
hosting mode described below; shell exit, deletion, host failure, and an
explicit toolset upgrade can end its process. It has a backend-generated UUID.

**Agent session** — a Claude or Codex conversation identified by the harness's
session UUID and transcript. A PTY may host several conversations sequentially;
resuming one in another PTY transfers the current association. Fugu launches
the Codex profile through `codex-fugu`: its PTY identity is `fugu`, while its
transcript uses the Codex canonicalizer.

**Workspace** — the filesystem checkout bound to a PTY session. A workspace is
either the canonical repo checkout (`main`) or a Sulion-created Git worktree on
an isolated branch. Collection sessions always use the primary repository's
canonical checkout; Claude and Codex receive the other current member roots as
additional directories. No workspace or member snapshot is stored per session.

**Published plan** — a durable, repo-scoped user-facing phase summary. A plan
can be attached to multiple live PTYs, while each PTY has at most one current
plan. It is independent of an agent's detailed internal planning state and
survives terminal exit. See [`plans.md`](plans.md).

The UI's primary object is the PTY session. Its timeline follows the current
agent conversation; repo timelines merge top-level correlated sessions.
Claude and Codex child-agent logs stay attached to delegated work. See
[meta-repositories](meta-repositories.md) for collection launch and scope rules.

### PTY lifetime and toolset upgrades

In dedicated container mode, devenv containers are keyed by Docker image
identity. New sessions use the current toolset; existing sessions stay in their
original container. The node adopts labeled containers and routes input,
snapshots, and exit events through each session's hosting identity.

The toolset-only image is content-addressed from `devenv/`. The node delivers
the server executable through a content-hashed, write-once path on the shared
run volume. A running devenv keeps the executable it started with. Separately,
the node atomically updates `/run/sulion/bin/sulion` on every start, so existing
shells get current CLI commands on their next invocation without restarting.

The explicit session upgrade action ends that session's shell and restarts it
on the current toolset, preserving its ID, label, working directory, and
workspace binding. The node reads the session row before ending the shell: an
agent runtime that was `starting` or `running` relaunches through the same
resume command as a session create, into its correlated conversation when that
conversation belongs to the same agent and fresh otherwise, falling back to
bash when the agent exits. Any other session gets a default shell.
Other sessions keep running. The launcher removes non-current containers once
they are stopped or connected with an empty inventory. It preserves the
current container and does not treat a disconnected inventory as proof that
running shells are gone.

Control or node replacement may disconnect the browser, but does not end
dedicated devenv shells. Standalone and E2E use the same server and socket
protocol in child-process mode; their shells end with the owning runtime.
Neither mode survives host reboot. Operational details are in
[deployment](deploy.md#pty-and-toolset-releases).

### Correlation

The backend injects `SULION_PTY_ID=<pty_id>` into the PTY's environment. A
`SessionStart` hook posts `{pty_id, agent_session_uuid}` to
`/run/sulion/correlate.sock`; the node records the association in Postgres
and updates the current-agent-session pointer on every new invocation. The same
socket accepts typed published-plan and activity commands from the `sulion`
CLI; both socket and REST paths call shared services.

Hook sources are `backend/hooks/session-start.sh` and
`backend/hooks/activity-hook.sh` (installed under `/opt/sulion/hooks/`).
Correlation and activity reporting are best-effort — hook failure is silent;
the JSONL still ingests.

Codex correlation comes from the launcher's process scan, including the
per-session thread-writer lock acquired at startup and writable rollout handles.
Lock candidates must carry an exclusive flock owned by the scanned process;
the scan waits while that process holds the startup cleanup coordination lock.
Historical lock probes and read-only history browsing must not rebind the PTY.
Fugu uses the same path.

Antigravity reports the conversation currently shown by its CLI through a
session-scoped title callback. Sulion uses the conversation UUID to bind the
PTY and the CLI state to report work and permission prompts.

### Compaction

Schema carries a nullable `parent_session_uuid` so a compacted child agent session links to its parent. Compaction records classify as maintenance: they keep the session's activity and turn timing intact and do not seed turns.

### Dead and orphaned sessions

Dead PTYs are marked in the UI and cannot be resurrected. Orphaned agent
sessions with a conversation UUID can resume in a fresh PTY using their
harness's native resume command.

## Ingestion

JSONL is source of truth. Postgres is the query layer. In the dedicated role,
the separate node-local ingester owns the boundary; control has no transcript
mount. See [`ingestion.md`](ingestion.md).

Code boundary:

- `backend/src/ingest/ingester.rs` — transcript polling + orchestration
- `backend/src/ingest/canonical/` — Claude, Codex, and Antigravity translation into the canonical event schema
- `backend/src/ingest/timeline/` — event interpretation and the incremental timeline reducer
- `backend/src/ingest/projection.rs` — the projection batch writer and `timeline_*` readers
- `backend/src/ingest/usage.rs` — cache-aware session spend, exact daily model attribution, and latest context-pressure projection

## Invariants — do not break

1. **Only the ingester reads JSONL.** REST handlers and WebSocket event pushes query Postgres. Never `fs::read` the `~/.claude/projects/` files from the request path.
2. **The terminal pane lives outside React's reconciliation.** `xterm.js` is mounted imperatively; WebSocket bytes pipe directly. React must not re-render the terminal container in response to PTY data.
3. **The ingester tolerates partial lines and unknown event types.** Only commit on trailing `\n`. Log and skip unknown types. JSONL format is not a stable public API.
4. **The shadow terminal emulator is fed continuously**, including while no clients are attached. Otherwise snapshot-on-reconnect lags. It lives in the devenv server process, next to the PTY masters.
5. **Ingester idempotency key: `(session_uuid, byte_offset)`.** JSONL is append-only, so byte offset is stable.
6. **Schema carries `parent_session_uuid NULL`** from day one.
7. **The node process owns no PTY masters.** Shells live in the devenv server (`backend/src/devenv/`), which dials the node over `/run/sulion/devenv.sock` and reconnects on its own; recreating the node container leaves shells running. The devenv container is never a compose service — `--remove-orphans` must not know it exists.
8. **Transcript rows are deleted only after a verified export, and rebuilds skip purged sessions.** The archive loop (`backend/src/archive/`) is the one path that removes `events`; it does so per session, after the session's object is in the bucket with a matching hash. A purged session (`claude_sessions.purged_at`) keeps its turn digest and has no events behind it: every projection rebuild and the admin reindex must check `purged_at` first, and the ingester queues a restore rather than appending to it. See [`ingestion.md`](ingestion.md#retention-boundary).

## Frontend shape

Three surfaces, one work area.

- **Rail + sidebar** — one optional meta-repository level above repos, plus
  published plans, PTY sessions, and isolated workspaces with
  resume/diff/delete actions. Collection sessions appear once at their
  meta-repository; repo sessions remain under the repo. See
  `frontend/src/components/Sidebar.tsx`.
- **Work area** — tab-strip over two horizontal panes. Terminal, timeline, overview, metrics, file, diff, reference, and secrets-management tabs all live here. Display modes (split / terminal-only / timeline-only) collapse the two panes to one; the hidden projection stays reachable through a peek overlay on desktop.
- **Mobile** — below 768px, the shell uses a drawer and a timeline-only single pane. Session navigation opens no terminal tab, terminal actions and peeking are unavailable, and auxiliary tabs such as files or references remain reachable. The effective mobile mode does not overwrite the persisted desktop display preference.

State management rules live in [`state-management.md`](state-management.md). Visual framework is in [`design.md`](design.md).

**Tab content renders by reference.** A root-level `TabHost`
(`frontend/src/components/tabhost/`) renders every tab's content exactly once,
through a portal, into a stable host element owned by a DOM registry. Panes and
the peek overlay render empty `TabSlot` containers that *claim* a tab's host;
the registry parents the host into the highest-priority claimant and detaches
it when nothing claims it. React only reconciles inside the host, so pane
drags, display-mode switches, and peeks move live DOM instead of remounting —
terminals keep their WebSocket and scrollback throughout. Host release happens
only when the tab leaves the store, never from portal cleanup (StrictMode runs
cleanup on mounted components).

The **terminal pane** is the one React-opaque island: imperatively mounted `xterm.js`, direct WebSocket pipe, no React re-render on bytes.

The **timeline pane** uses `react-virtuoso` — overnight sessions produce thousands of events; a non-virtualized list is unusable.

The **overview pane** projects every live PTY from `/api/app-state`, sorted by
operational activity, and enriches cards with the latest timeline turn. It does
not depend on which terminal/timeline tabs happen to be open.

The **plan modal** keeps fetched plan detail and edit state local. Open plan
summaries are ambient app state because the sidebar, overview, command palette,
and sessions all consume them.

The **secrets tab** manages static bundles and AWS IAM Identity Center connections. Timed terminal grants and
permanent repository grants live in terminal/session context menus. The broker
owns unlock state and storage, and uses node-registered repository identity for
permanent access. See [`secrets.md`](secrets.md).

## Backend surface

### Browser authentication and sign-out

The browser refreshes access tokens 60 seconds before expiry, accounting for
Cognito's cached clock drift. Concurrent requests share a session refresh. The
shared `authFetch` boundary recovers an HTTP 401 once with refreshed credentials,
reusing a newer token if another request already refreshed. Only an explicit
401 is replayed, with the same body and abort signal; network failures and
server errors never replay a mutation. Explicit caller credentials and stream
bodies are not replayed. A confirmed rejection returns to the login
screen. HTTP 403, server errors, and network failures retain credentials. A
temporary refresh failure on page load shows a retrying state with exponential
backoff up to 30 seconds. REST, broker, streamed timeline reads, and WebSocket
ticket issuance use this boundary.

Request generations prevent an earlier login's responses or SDK storage writes
from clearing or overwriting a newer login, or restoring a signed-out login.
A late rejection of a token superseded by another refresh also retains login.
The broker's authority-check response marks confirmed expiry or revocation;
database errors, bounded query timeouts, broker connection failures, and machine
credential rejection return HTTP 503 with `Retry-After: 30`. Requests remain
denied until checks recover. WebSocket attachments close when authority cannot
be established, preserving their PTYs for reconnection.

The backend and broker refresh Cognito's public signing keys every 15 minutes
in the background. Each successfully fetched key set remains usable for 60
minutes from that fetch; failed refreshes keep the previous set without
extending its lifetime. Failures at minutes 15, 30, and 45 therefore do not
interrupt authentication with known keys. At minute 60, a successful refresh
is required before those keys can be used again. This key-cache lifetime does
not extend the expiry of any login token.

When no usable signing key is available because a fetch failed, authentication
returns HTTP 503 with `Retry-After: 30`, preserving the browser login until
requests can succeed again. Refreshes for unknown key IDs are coalesced and
limited to one attempt per 30 seconds. A successful fetch that does not contain
the requested key, an invalid token, or a revoked login still returns HTTP 401.
Refresh warnings include the underlying fetch error for operational diagnosis.

**Sign out (this device)** clears Cognito credentials in this browser profile
without contacting the broker. **Sign out (all devices)** first calls the
authenticated `POST /broker/v1/session/revoke`, then clears local credentials.
If revocation is unavailable, the UI reports the failure and permits a retry.

The broker stores a per-principal `revoked_before` cutoff. Tokens whose original
Cognito `auth_time` is at or before that cutoff lose Sulion access, including
tokens refreshed from those logins. Fresh authentication after the cutoff is
required. Missing, invalid, and expired tokens cannot write a cutoff. An already
revoked token receives an idempotent 204 for a sign-out retry without changing
the cutoff or invalidating newer logins. This revokes Sulion access; it does not
perform shared-pool Cognito global sign-out.

Emergency revocation is an internal broker operation: `POST /v1/auth/revoke`
with JSON `{"sub":"<Cognito subject>"}` and the broker registration credential
as a bearer token, reachable through the pinned LAN gateway as
`/broker/v1/auth/revoke` and never through the public proxy. WebSocket tickets
carry their principal and access expiry, are single-use, and expire after 30
seconds; open sockets end at access expiry or within a few seconds of
revocation, and ending an attachment never ends its PTY. The decision is
recorded in [ADR 0010](adrs/0010-cognito-authentication-with-broker-held-revocation.md).

### Control API

The control process owns REST management (`GET/POST/PATCH/DELETE` on sessions,
repos, meta-repos, plans, timeline, library, git, stats), durable operations, and browser
WebSockets. Session, terminal, repo, file, Git, upload, and workspace handlers
resolve the durable node owner and use closed protocol request types; they do
not open local repository paths in remote-node mode. See
`backend/src/api/routes.rs` and `backend/src/api/node_proxy.rs`.

Repo-scoped filesystem/git routes target the canonical checkout. Workspace-scoped
routes under `/api/workspaces/:id/*` target the session-bound checkout/worktree.
Deleting an isolated workspace removes the Git worktree registration, optionally
deletes its Sulion branch, and marks the workspace row deleted; main workspaces
are not deletable.

The node's repo-state loop records each checkout's `origin` remote, with any URL
credentials removed, in `repo_runtime_state`. For GitHub remotes it also polls
the GitHub Actions API for the latest run on the checked-out branch
(`backend/src/repo_ci.rs`). It authenticates with the `GH_TOKEN` that
all-terminals grants give the `gh` program, redeemed from the secret broker the
way a terminal redeems it (see [secrets.md](secrets.md#broker-api)), cached for
ten minutes, and checks every repository every ten minutes. Without that
token it polls anonymously on a slower cadence sized to GitHub's budget of 60
requests per hour. A rate-limit response pauses every check until reset.
The control API derives the GitHub web URL from the stored remote when it reads
the row.

Meta-repository membership lives only in Postgres. Creating a collection
session loads the current members, records the group id and primary repository
on `pty_sessions`, and passes secondary canonical repo roots to the node. Group
edits affect later launches and resumes; they do not trigger filesystem work.

WebSocket attach asks the owning node for a snapshot rendered from its
continuously fed shadow `vt100` emulator, then bridges live bytes through
control. The browser first exchanges its Cognito JWT
for a 30-second, single-use ticket and carries that ticket in the WebSocket
subprotocol header, keeping credentials out of request URLs and access logs. An
application ping/pong keeps idle terminals alive through the ALB. Inbound:
keystrokes and `TIOCSWINSZ` resize. Multi-viewer is mirrored; inbound is
last-writer-wins (single-user tool).

The node launches PTYs with Sulion-managed wrapper tools on `PATH`:

- `cl` / `co` for correlated Claude/Codex startup
- `sulion-agy` for correlated Antigravity startup
- `sulion-retrieve` for transcript/timeline retrieval
- `sulion-code` for structural code navigation
- `sulion plan` / `sulion activity` for published progress and operational state
- `sulion archive` to queue transcript archive cycles and restores for the control process
- `with-cred` for env-bundle injection into one command
- `docker` as either the real CLI in direct mode or a constrained runner client

`with-cred --` is the only supported secret-consumption path. Grants enable a
secret for one PTY with a TTL, for one repository without an expiry, or for
every terminal at the lowest precedence and only for listed program names, so
any other command still needs a grant. The backend does not own the broker
master key and does not expose an alternate secret-injection mechanism.

### Delivery metrics

Metrics places one aggregate DORA rollup across all repositories inside Delivery
flow above the plan burndowns. The rolling 30-day view
shows deployment frequency, median change lead time, change failure rate,
median failed deployment recovery time and deployment rework rate.
Unknown evidence is distinct from a measured zero;
failure and rework rates require every deployment in the window to be classified.
Portfolio medians use the underlying commit and incident samples. The summary
includes repository collection coverage; it does not average repository medians.
The metrics poll returns summaries only. Deployment details load on demand in
25-record pages through `GET /api/metrics/deployments`, optionally scoped by
repository, with a deployment-time/ID cursor. Indexed lookups restrict commit
aggregation to deployments in the reporting window. Saving an outcome refreshes
DORA through `GET /api/metrics/dora` without reloading token, flow and churn data.

The node's repository manager collects Actions history alongside its ordinary
status loop, reusing the same brokered `GH_TOKEN` for `gh` and GitHub rate-limit
pause. The automatic source recognizes main-branch push/manual runs with the
Ahara `deploy-truenas` action, `Deploy to TrueNAS`, `Deploy to Komodo`, or
`Terraform deploy` steps. A TrueNAS deployment takes precedence over its
preparatory Terraform apply. Successful deploy steps count even when a later
reporting step fails. Other pipelines remain unavailable rather than being
inferred from general workflow success. History collection requires the
every-terminal `GH_TOKEN` grant for `gh` and checks every 30 minutes; collection
errors retain the last evidence and are visible in deployment details.

`dora_deployments` stores run-attempt identity and explicit production outcomes.
`dora_commit_deployments` records each commit's first observed production
deployment using node-local Git history; the earliest observed deployment
establishes a baseline and does not claim historical lead times. Metrics reads
these tables through Postgres only. Operators record healthy/failed outcomes,
failure/recovery times and unplanned incident rework in the expandable
deployment details. The authenticated outcome update route is
`PUT /api/metrics/deployments/:id/outcome`. Polling preserves those annotations;
repository renaming carries their history with it, and the durable archive dump
includes both tables.

### Library and future prompts

Reusable prompts and saved references live in `library_entries`, keyed by
`(kind, slug)`, and are served by the control API. They require no node-local
library directory. See `backend/src/library.rs`.

Deferred follow-ups written against the agent session a PTY is currently
correlated to live in `future_prompts`, keyed by `(session_uuid, id)`, with a
`pending` or `sent` state. `future_prompt_session_state` records the pending
count and revision for app-state reads. Both library entries and future prompts
survive control restarts and are available to the API regardless of deployment
topology.

Future prompts are one-off follow-ups bound to a transcript session. They
disappear from that PTY's queue when the session is no longer current.
Routes are `GET`/`PUT` on `/api/sessions/:id/future-prompts` and
`DELETE`/`PATCH` on an individual entry. See `backend/src/future_prompts.rs`.

Library and queue injection targets the timeline composer in effective
timeline-only mode, including mobile, and the terminal in split or
terminal-only mode. Injection into the composer does not submit it; the user
still sends the text. Submitted-prompts tracking below records actual timeline
sends separately from queue state.

### Submitted prompts

Every prompt sent from the timeline input is written to `submitted_prompts`
before its bytes go to the PTY, because a harness sitting on a startup dialog
swallows typed text without a transcript trace. A control-process reconciler
matches open rows against `timeline_turns` in the PTY's transcript sessions by
whitespace-normalized text within a time window, storing the turn's
`(session_uuid, turn_id)`; unmatched rows stay listed until dismissed. The
per-session Submitted Prompts window (`GET`/`DELETE` under
`/api/sessions/:id/submitted-prompts`) is deliberately outside the timeline,
which only knows turns that exist.

The same module gates the prompt route and the timeline input: a running
harness counts as ready once its correlation landed after the launch started
(`pty_sessions.current_session_correlated_at` against
`agent_runtime_started_at`), which is when Claude's SessionStart hook has
fired or Codex has opened its per-session thread-writer lock, both downstream
of the startup dialogs,
or once the harness has reported activity of its own through a hook, the
`sulion activity` CLI, or its transcript. Until then, and while the agent waits
on a terminal question, the input closes with a `force` escape hatch. See
`backend/src/submitted_prompts.rs`.

### Model switches

Both harnesses can move a session onto a different model without being asked.
Codex applies new thread settings between turns (`thread_settings_applied`)
and starts the next turn on the new model with a `<model_switch>` developer
note; Claude Code writes a `fallback` content block mid-turn when the primary
model's request is retried on the fallback model. Neither records a reason,
and in the timeline the model is only a metadata line.

The ingester compares every model-bearing record against two baselines on
`agent_session_metadata`: `observed_model`, the model the last record ran on,
and `confirmed_model`, the model the session launched with or the user later
accepted. A change from the observed model writes an `agent_model_switches`
row; a change away from the confirmed model is `enforced`. The row carries
the evidence the transcript held near the switch — Codex's last rate-limit
snapshot, Claude's fallback block and request iterations — because that is
all either harness leaves behind.

Enforcement is a control-process loop (`backend/src/api/model_switch_routes.rs`)
that sends the interrupt key to any live PTY whose running turn belongs to
an enforced, unacknowledged switch, through the same node request as the
prompt bar's Interrupt button. The app-state poll carries the oldest such
switch per PTY as `pending_model_switch`, and the timeline pane opens a
confirmation dialog on it. *Continue* adopts the new model as confirmed;
*Dismiss* keeps the previous one expected, so switching back by hand is
recorded without being enforced. Routes are `GET` on
`/api/sessions/:id/model-switches` and `POST` on
`/api/sessions/:id/model-switches/:switch_id/acknowledge`. Detection lives in
`backend/src/model_switches.rs`.

### Retired device access

Device pairing, tokens and device file routes have been removed. Browser file
access uses Cognito. LAN development-node pairing is a separate signed protocol
and remains supported. See [the retired Ableton contract](ableton-file-contract.md).

## Broker surface

The broker is a separate Rust service and container. It stores encrypted secret payloads, tracks active grants, validates direct browser requests for secrets/grants management, and redeems active grants for `with-cred`.

Its responsibilities are intentionally narrow:

- store static bundles and renew managed AWS role credentials on demand ([ADR 0045](adrs/0045-managed-aws-credentials.md))
- manage timed PTY grants, permanent repository grants, and every-terminal grants
- redeem active grants through `with-cred --`

It does not run PTYs, ingest transcripts, or serve the main application API.

## Retrieval Service

The retrieval service is a separate Rust service and container for
agent-facing transcript/timeline search. It reads canonical Sulion Postgres
tables directly and does not duplicate transcript text into another projection.
Semantic indexing stores source-key freshness in `retrieval_embedding_sources`,
durable cursor backfills in `retrieval_embedding_backfills`, and embeddings in
`retrieval_embeddings`; result text is loaded from canonical event and timeline
tables at query time. The service schedules an initial keyset backfill on
startup when source state is empty; reindex requests schedule the same durable
backfills manually. The background worker advances backfills and drains pending
sources continuously while work exists.

PTYs use `sulion-retrieve`, which adds static bearer auth and Sulion context
headers from the PTY environment. See [`retrieval.md`](retrieval.md).

## Code Intelligence Service

The code-intelligence service is a separate Rust service and container for
agent-facing structural source navigation. It indexes compact facts about
mounted repos and workspaces: roots, file freshness, symbols, references,
imports, and jobs. It does not store full source text or serialized ASTs.
Indexing is owned by the code-intelligence service background worker. Startup
runs one discovery pass over allowed roots so a fresh deployment begins
indexing from zero. `sulion-code refresh` only marks a root or path dirty and
records deletions; the worker incrementally and idempotently drains pending
files into the index.
Navigation and search routes read the current index or mounted files and report
stale/partial state instead of performing hidden root indexing in the request
path.

PTYs use `sulion-code`, which adds static bearer auth and Sulion context
headers from the PTY environment. Scope is inferred from cwd. See
[`code-intel.md`](code-intel.md) and
[`adrs/0001-code-intelligence-agent-tool.md`](adrs/0001-code-intelligence-agent-tool.md).

## Container Runner and direct Docker

In brokered mode, the runner is a separate Rust service and the only Sulion
container with the host Docker socket mounted. PTYs see a `docker` wrapper that
sends the current working directory, PTY id, and argv to the runner. The runner
executes the Docker CLI from the same mounted workspace path after applying
Sulion policy: supported subcommands only, Sulion labels on created containers,
resource defaults, no privileged mode, no host namespaces, no extra caps, no
devices, no bind mounts, automatic attachment to the `sulion` Docker network,
and no interactive `-it` sessions. Compose commands go through a shim that maps
Compose's default network to the same external `sulion` network.

The runner is intentionally a command broker, not a Docker API proxy. A runner
compromise is equivalent to host Docker socket compromise; an agent compromise
is bounded by runner policy.

On the dedicated host, the runner is absent. `SULION_DOCKER_MODE=direct` makes
the wrapper exec the real Docker CLI against the system daemon on that
single-user machine. The node passes the mounted socket and its numeric host GID
to each devenv container, so non-root PTY processes inherit direct access
without hard-coding the host's Docker group. Because no runner exists in this
mode, `sulion postgres` is unavailable; repository integration tests use their
own harness through the direct Docker CLI.
The control plane never receives that socket and cannot manage either Docker
daemon. On the dedicated host, the node and its launched devenv can manage the
system daemon; the other services cannot.

## LAN development servers

On the dedicated host, a systemd-owned Unix socket in the shared home connects
every toolset to one development server registry. Each managed server runs
through the existing job runner. A supervisor in that toolset holds its
registration open and verifies the listening socket belongs to the job session.
Caddy alone terminates HTTPS. See [ADR 0044](adrs/0044-lan-development-servers.md)
and the [CLI guide](user-guide.md#development-servers).

## Deployment shape

OCI images plus the common Compose graph remain the portable application
contract. The production Compose selections divide the graph by ownership:

- the root TrueNAS selection starts the frontend, control-only `backend`,
  broker, and retrieval, with no source, workspace, transcript, code-intel,
  runner, or Docker mounts;
- `node` owns `/home/sulion`, PTY management, filesystem/worktree state, correlation, and
  the dedicated host's Docker socket, which it passes only to its launched
  devenv containers; and
- `ingester` mounts Claude and Codex transcript roots and the Antigravity CLI
  `brain` directory read-only.

Code intelligence mounts local repos/workspaces on the node host. Broker and
retrieval remain durable services backed by TrueNAS Postgres. The standalone
overlay plus the TrueNAS host-policy overlay provides the supported combined,
brokered runtime. Full setup is in
[`deploy.md`](deploy.md), and the completed topology decision is in
[`adrs/0002-hybrid-control-plane-and-dev-node.md`](adrs/0002-hybrid-control-plane-and-dev-node.md).

## Decision records

The shape above follows from decisions recorded one per file under
[`adrs/`](adrs/README.md). The founding ones are the separation of the live
terminal from the projected history ([ADR 0004](adrs/0004-live-terminal-and-projected-history.md)),
the browser workspace over a server-side general shell on the shared Postgres
([ADR 0005](adrs/0005-web-workspace-over-server-shell-and-shared-postgres.md)),
the canonical event schema ([ADR 0006](adrs/0006-canonical-event-schema.md)),
and the hybrid control plane and development node
([ADR 0002](adrs/0002-hybrid-control-plane-and-dev-node.md)). Each later
section of this document names the record that explains it where one exists.
