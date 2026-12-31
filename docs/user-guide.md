# Sulion user guide

A guide to sessions, review, prompts, and supervision. Screenshots are
captured against the real e2e stack (Rust backend + Postgres + seeded ingest)
through Playwright, then cropped to feature regions with Pillow, so they show
seeded fixture data rather than a production workspace. To regenerate:

```sh
make screenshots
```

That runs `frontend/e2e/99-tour.spec.ts` with
`SULION_SCREENSHOT_TOUR=1`, writes full-viewport PNGs and a bounding-box
manifest into `docs/screenshots/raw/`, then runs
`scripts/crop_screenshots.py` to emit the cropped PNGs this guide
references.

---

## Sign in and sign out

Sulion signs in through the shared Cognito pool. The login form completes a
software-token MFA challenge with a code-entry screen; un-enrolled users are
sent to the central enrollment app. Logins refresh themselves before they
expire. A temporary identity, broker, or database outage shows a retrying
state and keeps you signed in; only a confirmed expiry or revocation returns
you to the login screen.

The account menu offers two sign-out actions. **Sign out (this device)**
clears the credentials in this browser only. **Sign out (all devices)** first
revokes every earlier Sulion login for your account, including sessions that
would otherwise refresh themselves, then clears this browser. Revocation
closes browser attachments within a few seconds and never ends the terminals
behind them; it does not sign you out of other Ahara applications.

## Launch from the home screen

Open Sulion's HTTPS address on your phone, then choose **Add to Home Screen**
from the browser's share or menu controls (the label may be **Install app**).
Launch Sulion from that icon to use it without the browser toolbar. You may
need to sign in again in the installed app.

The installed app needs a connection to Sulion. Regular browser access,
including existing LAN HTTP URLs, continues to work as before.

## Sidebar — meta-repos, repos, sessions, files, library

Choose **Open**, **Sessions**, or **Full** at the top of the sidebar:

| View | Contents |
| --- | --- |
| Open | Running sessions, including idle shells, under a thin collapsible header for each repo or meta-repo that has one. Ended and orphaned sessions are excluded. |
| Sessions | All sessions grouped by repo and meta-repo, without Plans, Workspaces, Files, or Git sections. Empty repos start collapsed. |
| Full | The complete repository tree described below. |

Collapse, **New repo**, and **New meta-repository** stay in the header in every
view. Mobile defaults to Open; desktop defaults to Sessions. Each choice persists
separately in this browser. Compact views offer session search, visible `…`
action buttons, agent activity such as **Needs input**, and an expandable
**Library** button. Pinned sessions appear first within their group; activity
updates do not reorder the list. Workspace branch hints and unread markers remain visible.

![Sessions view](screenshots/13-sidebar-views.png)
![Open view](screenshots/14-sidebar-open.png)

Session names use your label first, then the agent's focus for the session, and
only show the session ID when neither is set. The sidebar and Overview show the
agent's current task on a smaller line beneath, so a routine step such as
"commit and push" never hides what the session is for. Tabs, the command
palette, and session dialogs use the same primary name.

**New session** in the Open and Sessions views opens a searchable
repo/meta-repo picker, including repos without running sessions. **Recent** at
the top holds the five repos or collections you launched into last. Click a
collection's header to show its repos, or its **+** to start a session across
the whole collection. In Full,
each repo row's **+** starts a session in that repo directly. New sessions
default to Antigravity in the main checkout; pick another agent or a plain
shell from the icon grid, or check **Isolated worktree**, before spawning.
**Back** returns to the repo picker. Collection sessions use canonical checkouts. Creating a session opens its supported tabs and closes
the mobile drawer. Rail and palette repo jumps switch Open to Sessions so the
target is reachable.

![New session picker](screenshots/22-new-session.png)

In Full, the left rail and sidebar provide the complete repository navigation.
Meta-repositories provide one optional organization level above repos without
moving any checkout. Their collection
sessions appear at the parent; each member repo keeps its published plans,
single-repo sessions, isolated workspaces, lightweight file tree, and Git
status. Ungrouped repos remain first-class. The **Library**
section at the bottom lists saved prompts and references. Just above the
command palette entry, the rail also exposes the **Secrets** manager tab.
Saved prompts can include `$name` placeholders; `$$` sends a literal
`$`. Clicking a saved prompt, or sending a queued future prompt, inserts
its text into the active session's visible input: the timeline prompt
box in timeline-only mode (and on mobile), the terminal otherwise.

![Sidebar](screenshots/01-sidebar.png)

Use a session's `…` button in compact views or on mobile, or right-click it,
for rename / pin / colour / open-timeline /
delete actions, including the shortcut to manage secrets for that PTY.
New agent sessions can target one repo or every member of a meta-repository.
Collection sessions use canonical checkouts only. The primary repo supplies the
cwd. Claude, Codex, and Antigravity receive the other current member roots as additional
directories. No member worktrees are created.
Right-click a repo for repo-level actions (open plans, open
repo timeline, repo diff, go to the GitHub repo, open the latest CI run).
Double-click a session name to rename in place.

For a GitHub repo, a chip before the branch badge shows the latest GitHub
Actions run on the checked-out branch: succeeded, failed, or in progress, with
its age. When a secret setting `GH_TOKEN` is available to every terminal, the
node uses it: every repo is checked every 10 minutes, including private repos
the token can read. Without one, the node polls anonymously, only public repos
get a chip, and checks run every 10 minutes while the repo has a commit from
the last 24 hours or a run in progress and every 6 hours otherwise.

To give agents GitHub read access without per-terminal grants, store a
read-only fine-grained token as a secret with `GH_TOKEN` and enable it for
every terminal in the Secrets tab with `gh` as its program.
`with-cred -- gh ...` then works in every terminal for reads, while any other
command still needs a grant. Granting a write-capable secret that also sets
`GH_TOKEN` to a terminal or repository replaces the read-only token there.

## Command palette

`Cmd+K` / `Ctrl+K` opens the command palette. It jumps to meta-repositories,
repos, and sessions, and can open a collection-session form. It drives the same
navigation the sidebar does — handy
when the tree is tall.

![Command palette](screenshots/02-command-palette.png)

## Create and resume sessions

Use a repo's new-session action to launch Claude Code, Codex, Antigravity,
Fugu, or a shell.
Fugu is a Codex profile launched through `codex-fugu`; it uses the same
transcript format and timeline support as Codex.

Choose **Launch Antigravity** and complete Google's sign-in in the terminal
the first time. Use `/model` in the Antigravity terminal to choose a model.
The timeline shows the model reported by Antigravity alongside the conversation.
From a shell, `sulion-agy --model <name>` starts with a selected model.

For a single repo, choose the canonical checkout (`main`) or an isolated Git
worktree. File and diff tabs opened for that session follow its workspace.
Collection sessions always use canonical checkouts; see
[meta-repositories](meta-repositories.md) for their scope.

A disconnected browser can reattach to a running terminal. A dead shell needs
the resume action to create a new PTY and resume the conversation; this moves
the current association instead of creating a second live owner of the history.
On the dedicated node, releases preserve running shells. **Upgrade toolset
(restarts shell)** in a live session's menu explicitly replaces that shell on
the current toolset, preserving its session identity and workspace. An agent
that was running comes back resumed in the same conversation; a session with no
running agent gets a plain shell. Combined standalone deployments do not preserve
shells across backend replacement.

## Workspace — terminal and timeline panes

On desktop, session navigation opens paired terminal and timeline tabs. The
terminal attaches to the live server shell; the timeline reviews its ingested
transcript. Use Display settings from the Overview modal or command palette
to choose **Split**, **Terminal only**, or **Timeline only**. A hidden
terminal keeps its connection and scrollback, and the desktop peek action
temporarily shows the hidden projection.

![Display settings](screenshots/17-display-settings.png)

Mobile uses a timeline-only pane and sidebar drawer. It does not open terminal
tabs or offer terminal peeking. File and reference tabs remain available, and
the desktop display preference is preserved.

![Mobile timeline](screenshots/23-mobile-timeline.png)
![Mobile drawer](screenshots/24-mobile-drawer.png)

![Workspace](screenshots/01-workspace.png)

Tabs support file, diff, overview, metrics, and reference kinds alongside terminal
and timeline, plus the Secrets manager tab. Plans open in a modal. Drag a tab
header onto the other pane's drop zone to split the work area; the layout persists
across reloads. The tab context menu can also close stale terminal and
session-timeline tabs whose backing session is no longer associated.

| Shortcut | Action |
| --- | --- |
| Cmd/Ctrl-K | Open command palette |
| Cmd/Ctrl-M | Open Overview; its links also reach Metrics and Display |
| Cmd/Ctrl-Shift-D | Cycle desktop display modes |
| Cmd/Ctrl-Shift-E | Peek at the hidden desktop terminal or timeline |
| Cmd/Ctrl-Shift-B | Toggle the desktop sidebar |
| Cmd/Ctrl-Shift-X | Close the top modal |

Escape goes to the focused terminal, including in terminal Peek.

## Timeline — turns, filters, detail

Events are grouped into **turns** (prompt → tool calls → summary). The
turn list selects the detail to read. **Timeline settings** above the prompt
input opens filters, text size, and **List / Grid / Hidden** turn navigation.
Grid mode adds a separate **Turn grid** flyout button. These settings apply to
every open timeline and persist across reloads; terminal text size is separate.

![Timeline settings](screenshots/18-timeline-settings.png)

Filter chips hide speakers, operation categories, and bookkeeping traffic;
the **FILE** input selects turns that touched a path. The **Follow latest**
down arrow beside **Timeline settings** selects the newest turn and stays
blue while following. Selecting a turn in the list or grid turns it off.

The pinned header shows when the turn started, its recorded duration, and
the time of the last assistant reply. Hover over either time for the date.
Hover over the clock to the left of an assistant reply to see its local
date, time and time zone, elapsed time since the turn started, and the gap
from the previous reply. Click or tap to pin the details. Press Escape,
click outside, or tap the clock again to dismiss them. Replies without a
recorded time have no clock. **Timeline settings → Show → timestamps**
hides the clocks while keeping the pinned summary.

![Timeline turn](screenshots/03-timeline-turn.png)

Prompt and assistant text render as GitHub-flavoured markdown. TeX math
renders through KaTeX: `$$ … $$` on its own lines or the LaTeX `\[ … \]`
form for a display block, `$$ … $$` within a line or `\( … \)` for inline
math. Single-dollar `$x$` is deliberately not math, so shell variables and
prices in prose stay as written. A link to a repo-relative path, with an
optional `:line` or `#L12` suffix, opens that file in a Sulion file tab for the
session's repo and workspace; `http(s)` links open in a new browser tab.
Nothing in turn detail navigates the app itself.

File paths in prose or inline code also open file tabs. Absolute checkout
paths resolve to the session's repository or workspace. When a message states
a directory and then lists filenames, those names resolve within that
directory. Referenced images appear inline; click an image or its filename
to open the full file. This works in existing turns as well as new ones.
Image reads use the same authenticated file routes as the file viewer. If a
preview fails, its file link remains available. Fenced code stays literal.

**Copy turn as markdown** copies the prompt, assistant text, and one header
per tool call. Open tool detail for full inputs, results, and diffs; those are
not embedded in the copied digest.

Long prompts start as a short preview with **Show full prompt**. The **Full
screen** button opens the turn's output in a reader that keeps tool expansion
and reading position; on mobile, tapping assistant text opens the same
reader. Codex agent-to-agent messages show their author, recipient, and
type, collapsed by default. Transcript bookkeeping such as API request
records and compaction stays hidden unless the bookkeeping filter is on.

## Timeline input and prompt recovery

Use the prompt bar to **Send** to an idle agent or **Steer** a running turn.
The interrupt button stops the current turn through the terminal's interrupt
input. Large text and clipboard images can be saved into the session workspace
with paste-as-file; the composer receives the resulting file reference.

During harness startup or a terminal question, the composer closes and explains
why. On desktop, open or peek at the terminal to resolve the dialog. **Type
anyway** allows an intentional override. Mobile has no terminal view, so a
terminal-only startup interaction needs a desktop attachment.

The **Submitted prompts** button lists recent timeline sends, including text
that never matched a transcript turn. Each submission is saved before delivery.
Use copy or retry to recover unmatched text, or dismiss the record. A matched
record means the prompt appeared in a transcript; it does not mean the agent
completed the requested work.

![Submitted prompts](screenshots/19-submitted-prompts.png)

If the harness changes away from the session's expected model, Sulion records
the switch, interrupts its running turn, and opens a model-switch dialog.
**Continue** accepts the new model. **Dismiss** retains the previous expected
model; it does not switch the harness back. The dialog shows available
transcript evidence, which may not explain why the harness changed models.

## Library and future prompts

Save reusable prompts and assistant references from timeline context menus.
The Library lists them across sessions; prompt templates ask for `$name`
values before insertion. Library entries are stored in Postgres.

Future prompts are one-off follow-ups queued for the current agent conversation.
Open the session's future-prompt queue to edit, insert, or remove an entry.
In timeline-only mode, insertion fills the composer and still needs Send or
Steer; in split or terminal-only mode it targets the terminal input. A queue
entry marked sent is separate from the actual submission records above.

## Published plans

Each repo's **Plans** subsection shows active and paused plans with phase
progress and the current phase. Open the repo plan index to start a plan with
named phases, optionally attach it to a live terminal, or reopen closed history.
The plan detail workspace edits phase descriptions, statuses, status notes,
attachments, plan metadata, and closure, plus the plan's guidance: an
outcome, principles, assumptions, and boundaries labeled as user
requirements, user corrections, or agent proposals. Its history records
meaningful transitions, including guidance edits with their before and after
values. A phase can open a branch plan for a prerequisite or expanded
milestone. Branches appear beneath their parent with a trail back to the root;
**Return** completes a branch and moves the terminal back, while **Abandon**
cancels it. A parent cannot close while it has an open branch.

![Plan index](screenshots/20-plan-index.png)
![Plan detail](screenshots/20-plans.png)

Published plans are a lightweight progress interface, not a replacement for an
agent's detailed working plan. Agents can publish the same state from a Sulion
PTY with `sulion plan`; see [`plans.md`](plans.md).

## Overview — engineering teams

The rail's Overview button opens **Overview** as a tab; `Cmd+M` / `Ctrl+M`
opens the same view as a modal whose header links also reach Metrics and
Display. Overview shows every live terminal, whether or not its terminal tab
is currently open. Meta-repositories appear as teams containing the current
member repositories' terminals and open plans; collection sessions appear once
in that team and are labeled as collection work. Repositories outside a
meta-repository remain their own teams. Teams needing attention appear first.
Each card combines the agent's operational state and short summary, attached
plan/current phase, latest report, model, uptime, cumulative token spend,
average token rate, and context remaining. Context is only shown when the
transcript reports both current usage and a context window; unavailable signals
are labeled honestly. Open plans remain visible even when no terminal is
attached.

![Overview](screenshots/15-overview.png)

## Development servers

On the dedicated devbox, launch a browser preview from the checkout with
`sulion register process -- pnpm dev`. Give the user the printed HTTPS URL.
The [LAN directory](https://dev.local.ahara.io/) links to active previews.
Overview → Development servers also shows the port and owner, with controls
for logs, restart, stop and opening the owning terminal.

```sh
sulion register process -- pnpm dev
sulion register process -- pnpm --dir frontend dev
sulion register process -- pnpm --filter @example/frontend run dev
sulion register process docs -- python3 -m http.server '{port}' --bind 127.0.0.1
sulion register process --path /api --port 5000
sulion process list --json
sulion process logs docs
sulion process restart docs
sulion process stop docs
sulion process unregister --path /api
```

Registration returns after the server answers HTTP and Caddy accepts the
route. The command runs as a Sulion job in the originating toolset. Sulion
sets `HOST=127.0.0.1`, `PORT`, `SULION_DEV_URL` and the Vite allowed hostname.
Use `{port}` in the command for servers that ignore `PORT`. Direct Vite and
plain Vite package scripts get explicit loopback and strict port arguments.
This includes pnpm's `--dir`, `-C` and single-package `--filter` forms. Sulion
preserves explicit port arguments. If the job answers HTTP on another port
during startup, Sulion reports both endpoints and keeps waiting for the
assigned one. Check `sulion process logs` for the same warning during startup.
Use `--port NUMBER` before `--` when a command needs a fixed port. With no
command, it attaches a running checkout-owned HTTP listener reachable on
IPv4 loopback. Check the server's identity first. Sulion skips known agent
listeners during discovery and refuses to attach them, even with `--dup`.
An attached process retains its own lifecycle and logs.
Unregistering detaches it. For a managed job, unregistering stops the job.

The default hostname follows the checkout. A Git worktree gets its own
suffix. Repeating a registration for the same checkout, service name and
path returns the current server, even from another terminal. Use `--dup`
to start a separate instance even if Sulion detects a manual server. It
uses the base name when free, then the first available suffix starting at
`-2`. Sulion leaves manual servers alone. The same name
can route multiple paths in one checkout. The longest matching path wins
and the application receives the original path. Use the same `--path`
when managing a route. Use `--json` before the command separator for tools.

Previews are accessible to trusted LAN clients without Sulion sign-in. Keep
private files and credentials outside any served tree. Bind to loopback to
avoid exposing the application directly. Use the existing direct LAN ports
only for explicit raw-port needs.

## Reading workspace artifacts

Agents can inspect project artifacts from the workspace terminal. For example,
`sulion artifact build.zip` lists members. Append
`--member results.json --pointer /tests --offset 25` to read the next page
of test records. ZIP and tar member reads do not extract files.
`sulion artifact project.sqlite --table runs --schema` lists columns.
Replace `--schema` with `--where status=failed` to read matching rows.
These commands return JSON that names the source, selection, and next offset.

### Runtime evidence

Run `sulion job run NAME --ready REGEX --match REGEX -- COMMAND ...` in
the harness's background command tool. Readiness, subscribed line matches and
the process exit appear as separate JSON events. A background subscription
such as `sulion job wait NAME ready` finishes when that event arrives. The
harness can deliver its background tool result while the agent continues other
work. The command's output buffering determines when lines become observable.
Every event includes a sequence number. After match 3, for example,
`sulion job wait NAME match --after 3` waits for the next match. Start that
wait in a background tool that delivers completion to the agent. To receive
all later events through exit in one subscription, run
`sulion job events NAME --after 3 --follow`. Each subscriber has its own cursor.
Use `sulion job events NAME` for the event history and `sulion job tail NAME`
for the latest output. Each run uses a fresh name in the current terminal.

`sulion profile PATH --limit 10` ranks recorded V8 CPU or macOS sample
stacks by their self time or sample count. The result names its unit and
includes source locations when the capture supplies them.

`sulion debug gdb -q -nx -i=dap` opens a workspace debugger. Pass another
installed stdio DAP adapter to use that adapter's launch or attach options.
The command initializes the adapter and streams its responses and events.
Send one JSON request per line. For GDB, send `launch` with a `program`,
`setBreakpoints` with a source path and lines, then `configurationDone`.
After a `stopped` event, use its thread ID for `stackTrace`, the returned
frame ID for `scopes`, and the scope's `variablesReference` for `variables`.
Send `continue` to resume and `disconnect` to close. For example,
`{"command":"stackTrace","arguments":{"threadId":1}}`.

### CI and conflicts

`sulion ci` looks up Actions runs for HEAD. Pass a revision to read another
commit. Failed runs include their jobs and URLs. Use
`sulion ci REVISION --log JOB_ID` to open that job's log. In managed
environments the command runs GitHub reads through `with-cred`.

`sulion conflict` lists unmerged files in the checkout. Supply a path to
list its regions and a region number to read both sides, the common base when
present, and the exact old text. Pass this region and its snapshot to
`sulion-code prepare` and apply the replacement with the native editor.

## Metrics and background jobs

Open **Metrics** from Overview to inspect input, cached input, and output
tokens, daily usage, and model-attributed cost estimates. Input includes cache
writes and excludes cache reads. Prices are the displayed catalog's
standard-tier API rates applied to recorded usage, not subscription charges or
historical invoices. Unknown model prices leave totals visibly incomplete.

**Tool outcomes** counts retained calls per tool over seven days. Expand an
outcome to open one of its recent calls, including the full input and result.
When recorded evidence cannot establish an outcome, the count is shown separately.
In Overview, a child assignment opens its originating timeline call. The parent
turn's task row opens the full assignment and the child transcript. Expand the
routed agent reply in that timeline to read the delivered message.

The same view shows Git activity, file-write hotspots, and plan flow. Branch
plans contribute leaf phases to their root's burndown without double-counting
the parent phase. **Delivery flow** also carries five DORA tiles aggregated
across every repository over the last 30 days: deployment frequency, change
lead time, change failure rate, failed deployment recovery time, and
deployment rework rate. Evidence comes from the known deploy pipeline on
`main`; repositories without it read as unavailable rather than zero. Open
**Deployment details** to page through deployments and record each one's
production outcome, failure and recovery times, and whether it was unplanned
rework; failure and rework rates stay unknown until every deployment in the
window is classified. **Background jobs** shows active work, progress,
stalled writers, and recent completed, failed, or interrupted jobs.

![Metrics](screenshots/16-metrics.png)
![Delivery flow and DORA](screenshots/16-metrics-flow.png)

## Inline thinking

Thinking appears in the turn detail with the same Markdown formatting as
assistant text, in the order the agent produced it. Use the thinking toggle in
**Timeline settings** to hide it.

## Tool hover card

Hovering a tool row in the turn detail previews the full input and
result without expanding the row — useful for skimming a long turn
without losing your place. Pinning holds the card open.

![Tool hover card](screenshots/05-tool-hover.png)

## File tab with traceability

Opening a file from the sidebar tree (or from a tool reference) opens
a **File tab**. Above the body, the **Related timeline turns** panel
lists every turn that touched this file across the current session,
with a direct jump-back into the timeline.

![File tab](screenshots/06-file-tab.png)

The trace rows carry enough metadata — tool kind, speaker, timestamp —
to pick the right turn without opening each one.

![File traceability rows](screenshots/06-file-trace.png)

## Diff tab

Right-click a dirty file in the tree → **Open diff** to review the
working-tree changes. Each file hunk has its own **stage** button.

![Diff tab](screenshots/07-diff-tab.png)

## Secrets manager

The **Secrets** tab is Sulion's credential-management surface. Secrets
are stored as env bundles of any variables. Grants are made from a
terminal/session context menu, for a time or permanently for the
repository, or from the Secrets tab for every terminal. `with-cred --
<command>` injects everything granted to the terminal into that command.

The tab supports secret metadata and explicit key/value pairs. Once a
secret is saved, the UI shows only env key names; blank values on update
keep the existing value. Right-click a session or terminal tab and use
**Secrets** to enable a bundle or revoke an active grant.

![Secrets manager](screenshots/21-secrets.png)

## Context menus

One consolidated menu layer drives right-click actions on sessions,
tree nodes, tab handles, timeline turns, and library entries.

![Session context menu](screenshots/08-context-menu.png)

## Rename, pin, colour

Sessions can be renamed (double-click or **Rename** in the menu),
pinned to the top of their repo, and tinted with a colour. Pinned
sessions show a sigil; coloured rows get a stripe of the chosen tone.

![Pinned and coloured session](screenshots/09-session-pinned.png)

## Stats strip

The bottom of the sidebar carries a compact stats strip — the development
node's memory and CPU, Postgres size, event counts, live PTY and agent
session counts. Memory and CPU describe the machine your terminals actually
run on, so they read as dashes while no node is connected. Clicking expands
it into a detail panel.

![Stats panel](screenshots/10-stats-strip.png)

## Child-agent logs

For Claude and Codex sessions, delegated work stays associated with its parent
turn. **View agent log** opens the available child transcript in a modal
without losing the parent selection. Concurrent children retain separate logs.

![Agent log modal](screenshots/11-codex-subagent.png)

---

For the features referenced here, see
[`CHANGELOG.md`](../CHANGELOG.md) for the shipped-feature history and
[`backlog.md`](backlog.md) for what's still on the roadmap.
