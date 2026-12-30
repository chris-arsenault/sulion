# Frontend state management

Single paradigm: **Zustand for app-wide state**, **component-local
`useState` / `useReducer`** for tab-internal working state, and a
small **typed app command layer** for transient cross-surface actions.
No React context stores.

## Stores

| Store | Purpose |
|---|---|
| `SessionStore` | PTY sessions, repos, meta-repos, workspaces, open-plan summaries, selected-session URL sync, both hierarchy expansion maps, unread tracking, polling. |
| `RepoStore` | Per-repo git status, file tree state, expansion state, polling. |
| `TabStore` | Thin tab registry only. |
| `DisplayStore` | Persisted desktop display mode, sidebar pin, and separate desktop/mobile sidebar views; transient peek visibility. |
| `TimelineControlsStore` | Shared, persisted timeline filters, turn-navigation mode, and timeline text size. |
| `TurnDetailStore` | Shared unfiltered turn records, resumable cursors, and coalesced reads for session, repository, and subagent views. Retains at most 24 turns unless active consumers require more. |
| `ContextMenuStore` | Ephemeral open/close state for the global context-menu layer. |

Each store is a singleton Zustand store with selector-based reads.
Consumers are expected to subscribe to narrow slices or stable actions,
not whole-store objects.

## Transient coordination

Not every cross-surface interaction is durable state. Some flows are
imperative one-shots:

- open a file tab from the sidebar tree
- open a diff tab from a context menu
- reveal a meta-repository or open its collection-session form from the rail/palette
- close the mobile drawer after a selection
- inject prompt text into the active session's visible input
- refresh global library lists after a prompt/reference mutation

Those use the typed command layer in
`frontend/src/state/AppCommands.ts`, not `window.dispatchEvent(...)`
and not a Zustand store acting like an event queue.

Rule of thumb:

- If the data must be observed over time, survive remounts, or
  describe app structure, it belongs in Zustand.
- If the interaction is a transient "do this now" signal between two
  mounted surfaces, it belongs in the app command layer.

## The tab registry: thin by design

This is still the load-bearing architectural decision.

**Each tab is its own subtree with its own state, analogous to a
separate process in a desktop application.** The registry routes; the
tabs run.

The registry (`TabStore`) holds the minimum needed to know that a tab
exists and where it is:

```ts
interface TabData {
  id: string;
  kind: "terminal" | "timeline" | "monitor" | "metrics" | "file" | "diff" | "ref" | "secrets";
  sessionId?: string;
  repo?: string;
  workspaceId?: string;
  path?: string;
  slug?: string;
}
```

Plus pane membership (`panes`), active-per-pane (`activeByPane`), and the
explicit merged-layout selection (`activeSinglePaneId`). A merged layout
activates a tab through its actual owning pane; it never changes pane
membership merely because the tab was selected on mobile or in a desktop
single-pane mode.

The registry does **not** hold:

- Terminal scroll / selection / WebSocket state
- Timeline data, virtuoso scroll, current-turn selection, open flyout state
- File-tab fetched content, raw-toggle state
- Search query, scope, hit list
- Diff expanded-file set, stage-pending state
- Plan detail, event history, draft fields, mutation-pending state

File and diff tabs may carry `workspaceId`. That identifier is routing state,
not fetched tab content: it decides whether the tab calls canonical repo routes
or workspace-scoped routes.

The open-plan summary list belongs in `SessionStore` because the sidebar,
overview, command palette, and per-session current-plan projections all consume
it; full plan detail stays inside the plan modal.

Turn detail records have a concrete cross-surface need: the session timeline,
repository timeline and subagent modal can show the same turn. `TurnDetailStore`
shares those records and in-flight reads by transcript UUID and turn ID. Display
filters derive visible records locally. Selection, scrolling, tool expansion and
flyouts remain component-local; the store does not own those interactions.

Session selection routes through `useSessionNavigation`. Desktop opens the
paired terminal and timeline tabs. Mobile opens only the timeline, optionally
focused on a requested turn. Display mode remains a desktop preference; the
mobile projection derives timeline-only behavior without persisting a new mode.

The excluded tab-internal state above lives inside its owning component and dies
with the tab's mount lifecycle unless there is a concrete cross-surface need to
promote it.

`TabHost` renders each tab once into a stable DOM host. Pane slots and the peek
overlay claim that host by reference; moving it does not remount its React
subtree or terminal connection. State dies when the tab closes, not when it
moves panes or becomes hidden. See [architecture](architecture.md#frontend-shape).

## Shared timeline controls

Filters, including file path and follow-latest, navigation mode (`list`, `grid`,
`hidden`), and timeline font scale live in `TimelineControlsStore`. Changing
them in one timeline immediately changes every open timeline and persists the
preference. The Follow latest arrow beside the settings button edits that
same singleton. Resetting content filters leaves following unchanged.
Grid navigation has its own flyout. Flyout visibility and the selected turn
remain local to the timeline. Terminal text size remains a separate control.

`DisplayStore` owns desktop layout preferences. `displayPolicy.ts` derives
mobile timeline-only behavior and the prompt injection target without writing
over the desktop preference. Library and future-prompt actions use the same
typed injection command: timeline composer in timeline-only mode, terminal in
split and terminal-only modes.

Sidebar view choices persist separately under
`sulion.sidebar.view.desktop.v1` and `sulion.sidebar.view.mobile.v1`.
Changing viewport selects the corresponding preference without overwriting
the other. Sidebar search, creation drafts and Open-view group collapse stay
component-local; session
and meta-repo expansion continue to belong to `SessionStore`. Search reveals
matching groups temporarily without changing their saved expansion state.

## Why Zustand

The stores are shared widely enough that selector-based subscriptions
matter, and the app was already paying the cost of global state
coordination. Zustand gives:

- One state model across tab/session/repo/context-menu domains
- Stable action references without provider plumbing
- Narrow subscriptions so unrelated store updates do not fan out across
  the tree
- Simpler test setup once singleton resets are wired centrally

The thin-registry rule still matters. Zustand is used for subscription
granularity and explicit state ownership, not as permission to hoist
tab-internal state into a global store.

## Promotion rules

Default to local state. Promote data into a store only when at least
one of these is true:

1. Two or more surfaces genuinely need the same state.
2. An outside actor must be able to dispatch into durable state.
3. The state must survive component rearrangement because it describes
   app structure rather than tab internals.

If the need is cross-surface but transient, prefer a typed app command
instead of promoting one-shot signals into a store.

If the only argument is "we might need this elsewhere later", keep it
local.

## Testing

Stores are singleton state, so tests reset them centrally in
`frontend/src/test/setup.ts` before and after each test. Components no
longer need provider wrappers just to resolve store hooks.

The same setup resets the app command layer so one test's emitted
commands cannot leak into the next one.

For the context menu, tests that need the menu DOM should render a
`<ContextMenuHost />` alongside the component under test.
