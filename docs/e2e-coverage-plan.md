# E2E Coverage Plan

Planning-oriented view of the real-stack Playwright suite. This is meant to answer:

1. What high-level product areas are already covered end to end?
2. Which areas are only partially covered?
3. What is the next best test to add?

Status values:

- `Covered`: the main user path is exercised in a stable end-to-end way
- `Partial`: some meaningful path is covered, but important branches or variants are still missing
- `Missing`: no meaningful e2e coverage yet
- `Out of scope`: intentionally excluded from this suite

Current specs:

- `01` = `frontend/e2e/01-navigation-and-tabs.spec.ts`
- `02` = `frontend/e2e/02-timeline-and-workspace.spec.ts`
- `03` = `frontend/e2e/03-codex-and-stats.spec.ts`
- `04` = `frontend/e2e/04-library-and-terminal.spec.ts`
- `05` = `frontend/e2e/05-mobile.spec.ts`
- `06` = `frontend/e2e/06-mock-terminal.spec.ts`
- `07` = `frontend/e2e/07-agent-roundtrip.spec.ts`
- `08` = `frontend/e2e/08-secrets.spec.ts`
- `09` = `frontend/e2e/09-meta-repositories.spec.ts`
- `10` = `frontend/e2e/10-browser-security.spec.ts`
- `11` = `frontend/e2e/11-plan-tree.spec.ts`
- `12` = `frontend/e2e/12-timeline-images.spec.ts`

| Feature Area | Status | Priority | Current Coverage | Next Test To Add |
|---|---|---|---|---|
| Secrets and AWS sign-in | Partial | High | `08` creates, grants, redeems and revokes a static bundle. It also checks AWS region validation through the broker and keeps the setup draft at phone width. Broker integration tests exercise renewal against an isolated AWS fixture. | Verify device approval and role selection with the organization's identity provider. |
| Browser security policy | Partial | High | `10` exercises production nginx headers, retired/internal route denial, inline-script and framing rejection, exact S3-origin PUT permission with a storage response fixture, and Markdown/math/source/SVG rendering. All specs use the built frontend image. | Real Cognito MFA and real S3 IAM/CORS remain deployed acceptance checks. |
| Stack boot: backend + frontend + Postgres + seeded ingest | Covered | High | All specs run on the real stack, with Postgres and the backend now isolated in Docker. Claude/Codex JSONL is written, correlated, ingested, and then exercised through the UI. | Add one explicit seed-health smoke assertion so stack failures fail earlier and more readably. |
| Session discovery and navigation | Covered | High | `01`, `03`, `04`, `05` cover command-palette open, sidebar selection, compact session search, Open/Sessions/Full switching, and saved view preferences. | Add direct repo-jump and session unread-state assertions once that behavior is stable enough to test. |
| Session metadata management | Covered | Medium | `01` covers rename, pin/unpin, and color assign/clear from the sidebar. | Add reload persistence for renamed/pinned/colored session state. |
| Meta-repository organization and collection sessions | Covered | High | `09` creates a real metadata grouping from seeded repos, verifies the nested sidebar and rail, launches a canonical-root collection PTY through the UI, checks its repository-set environment, runs the deterministic Codex mock launcher, and verifies hierarchy/session persistence after reload. | Add edit/delete browser coverage for the atomic grouping API. |
| Workspace tabs and pane movement | Partial | High | `01` covers file/diff tab open, moving a file tab across panes, and reload persistence of restored workspace tabs. | Add tab close/reopen, context-menu move-to-pane, and active-tab restoration assertions. |
| Workspace isolation | Partial | High | Backend integration tests cover isolated worktree creation, main-worktree binding, workspace dirty-path queries, and session workspace metadata. Browser e2e does not yet create isolated sessions. | Add a create-session e2e path that selects isolated vs main workspace mode and verifies file/diff tabs stay workspace-scoped. |
| Timeline inspection: Claude path | Covered | High | `02`, `04`, and `07` cover turn selection, prompt detail, inline thinking order, save actions, and a live mock roundtrip that emits Claude-shaped assistant/edit/websearch/subagent JSONL into ingest. | Add multi-turn behavior once seed data includes more than one meaningful Claude turn. |
| Timeline file links and inline images | Covered | Medium | `12` exercises a Claude-shaped live mock response containing a directory and image filenames, authenticated PNG previews, responsive timeline display, and opening the correct file from an image on mobile. Component coverage uses the recent Claude message formats and checks absolute paths, workspace roots, Markdown images, source line links, literal code, failed previews, and object-URL cleanup. `10` also verifies CSP-compatible SVG blob viewing. | Add image navigation from a collection or repository timeline. |
| Timeline inspection: Codex lineage path | Covered | High | `03` and `07` cover the Codex task row, subagent modal, lineage drill-down, and a live mock roundtrip that emits Codex-shaped assistant/edit/websearch/subagent JSONL into ingest. | Add a richer Codex sidechain scenario with multiple delegated tasks and parent/child switching. |
| Overview tab | Partial | High | Unit coverage verifies that every live PTY appears without an open tab, attention and current-plan state render, and cards open the timeline or plan modal. No real-stack browser spec opens Overview yet. | Add an overview e2e scenario with two live sessions and verify attention ordering plus jumps to timeline and attached plan. |
| Published plans | Partial | High | `11` exercises eight nested sub-plans in the main sidebar and modal on desktop and mobile, sidebar progress and phase context, collapse/search behavior, touch targets, viewport fit, and draft retention. Component tests verify that sidebar nesting and collapsed branches survive summary refresh without fetching full plan details. Postgres-backed integration tests cover create/update/complete/history/app-state projection, the branch cycle (span anchors, depth-2 nesting, close refusal, return-to-parent), and guidance validation, live inheritance, and before/after audit history. Component tests also cover keyboard tree navigation, closed-plan filtering, creation, phase updates, branching, returning, guidance edits, rejected drafts, and ancestor refresh. | Add a real-stack browser scenario for sidebar creation, guidance editing and inherited reads, PTY attachment, phase completion, branch/return with the PTY following the work, Overview projection, and closed history. |
| Timeline filtering and faceting | Partial | High | `02` covers file-path filtering and recovery via `Show all`. | Add speaker/category/error/sidechain filter combinations and persistence of filter state. |
| File browser and nested tree navigation | Covered | Medium | `01` and `02` cover nested path expansion and opening tree files into tabs. | Add directory collapse/re-expand and dirty-file-only navigation cases. |
| File viewers | Partial | Medium | `02` covers JSON rendering and raw-mode toggle; `01` indirectly covers diff-open adjacency from a dirty file. | Add markdown, code-highlighted, ndjson, truncated, binary, and image viewer cases. |
| File trace integration back into timeline | Covered | Medium | `02` covers related-turn display and jump-back into the timeline from the file tab. | Add multiple related touches so ordering and disambiguation are tested. |
| Git review workflow | Partial | High | `01` covers opening a diff tab from a dirty file. | Add stage/unstage from `DiffTab`, full-repo diff, and clean-working-tree transitions. |
| Library: prompts and references | Partial | High | `04` covers save prompt, inject into a live mock terminal, save reference, and open reference tab. | Add prompt editing, prompt deletion, reference deletion, and behavior with no active terminal tab. |
| Terminal integration surfaces | Covered | Medium | `04`, `06`, and `07` cover prompt injection, snapshot-on-attach, typed input echo, streamed output, resize handling, large-text and clipboard-image paste-as-file, reconnect, dead-session UI, and mock agent launch from a real shell session. Timeline prompt-bar behavior has unit coverage but no full e2e path yet. | Add right-click paste, selection-copy browser coverage, and a prompt-bar-to-agent e2e path if those interactions prove stable enough under Playwright. |
| Stats / observability strip | Partial | Medium | `03` covers stats-strip visibility and expanded detail fields. | Add refresh/update behavior and thresholds or warning-state assertions once those semantics are stable. |
| Mobile shell | Covered | Medium | `05` checks the Open default, search, touch actions, drawer width, separate desktop/mobile preferences, and new-session navigation into a timeline without a terminal tab. It also checks that display/peek hotkeys leave the desktop preference unchanged and that the shell fits the viewport. | Add mobile file/ref navigation and drawer interactions with multiple open sessions/tabs. |
| Repo creation flow | Missing | High | Not covered by Playwright today. | Add a create-repo scenario against a temporary seeded git target or a local bare repo fixture. |
| Session creation flow | Covered | High | `05` creates a single-repo main-worktree session through the searchable mobile picker. `09` creates a collection session from the sidebar, opens its terminal/timeline tabs, and drives a mock agent roundtrip. | Add a single-repo isolated-mode browser case together with workspace-scoped file/diff assertions. |
| Failure and recovery paths | Partial | High | `06` now covers websocket reconnect and terminal exit/ended-session recovery. | Add API failure rendering and empty-state regressions. |
| Search surfaces beyond command palette | Partial | Medium | `01` and `05` cover compact sidebar session search; `05` also covers the new-session repository picker search. | Add timeline search when implemented. |
| Actual live agent integration | Out of scope | High | Intentionally excluded by requirement. The suite drives mock Claude/Codex launchers that emit deterministic JSONL into isolated transcript roots, not the real token-using agents. | None. Keep excluded unless requirements change. |

## What This Means Right Now

- The suite is strong on the core read/review workflow: ingest seeded transcripts, inspect them in the UI, move around the workspace, and save useful artifacts.
- The new launcher-backed roundtrip path gives direct browser coverage for Claude/Codex ingest parity without calling the real agents.
- The next highest-value additions are the remaining write-heavy operational paths: repo creation, git staging, and failure handling.
- File viewing is only partially covered; JSON works, but viewer-format breadth is still a clear gap.

## Suggested Next Additions In Order

1. Add a `DiffTab` stage/unstage test. It covers a real workflow and would exercise a path that currently has no browser coverage.
2. Add a repo-creation test. That closes the last obvious top-level sidebar action gap.
3. Add published-plan/overview and timeline prompt-bar e2e coverage for the new review/input workflow.
4. Expand timeline filter coverage beyond file-path filtering to speaker/category/error combinations.
5. Add file-viewer format coverage for markdown, ndjson, binary/truncated files, and image/svg behavior.

## Explicitly Excluded From This Plan

- Live Claude/Codex agent execution itself
- Cross-browser matrix work beyond Chromium
- Auth and multi-user concerns
- Long-running chaos or soak coverage beyond targeted reconnect/failure tests
