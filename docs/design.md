# IDT framework

Current visual framework and interaction conventions. The tokens in
`frontend/src/styles/tokens.css` are authoritative; keep this guide aligned
with shipped primitives and controls.

## Direction

Engineering telemetry. Muted canvas, saturated data, monospace as first-class. Sharp corners, no warmth, no whimsy. The app is a reading surface for poweruser operators on 4K, not a consumer product.

## Axes

Components pick **one** axis for their visual state. Never mix.

- **Semantic** — state-of-the-world: `ok` live/staged, `warn` stale/dirty, `crit` error/dead, `info` utility, `atn` attention/orphan/delegate, `mute` inactive. Every semantic state has `{-bg, -fg, -mark}` triples.
- **Category** — tool family: `create`, `util`, `delegate`, `workflow`, `plan`, `inspect`, `research`, `other`. Used for tool-type chips / badges, not for state.
- **Accent** — the single interactive axis (`--accent`). Hover, active tab, focus ring, selection shadow — all the same blue.

## Tokens

Dark-only in MVP. Light theme would drop in mechanically via a `[data-theme]` scope.

- **Canvas** — `canvas-0` page, `canvas-1` pane, `canvas-2` panel, `canvas-3` hover, `hairline` 1px separator, `scrim` modal backdrop.
- **Text** — `text-hi` (headings/active), `text` (body), `text-mid` (secondary), `text-lo` (metadata), `text-dis` (disabled).
- **Semantic × 6** as above.
- **Category × 8** as above.

## Typography — IBM Plex Sans + IBM Plex Mono

Loaded via `@fontsource`. One scale, five sizes: `--t-meta 11 / --t-ui 12 / --t-body 13 / --t-head 15 / --t-splash 18`. Weights `400 / 500 / 600`. Tabular numerals are the default for stats; apply `.tabular` or `[data-tabular]`. Uppercase metadata labels get `0.04–0.08em` tracking.

## Density lanes

Four heights. Every row picks one, no orphans.

- `--lane-xs 20` — dense tree rows, compact metadata
- `--lane-sm 28` — default UI (sidebar row, tab, filter chip, button)
- `--lane-md 36` — primary buttons, empty-state CTAs
- `--lane-lg 44` — mobile tap target (auto-applied below 768px)

## Iconography

Lucide (1.5 stroke) + custom sigils in `frontend/src/icons/sigils/`. Fixed sizes only: 12 / 14 / 16 / 20. No emoji. The custom sigils cover concepts Lucide doesn't carry cleanly: session live/dead/orphan, repo staleness ring, pty binding, dirty marker, unread, parent-session lineage, jsonl source, and one glyph per launchable agent.

Access via `<Icon name={...} size={14} />` — the barrel in `frontend/src/icons/Icon.tsx`.

## Tooltip tier rule

Each piece of information lives in exactly one tier.

- **Tier 0** — always on-screen via glyph + colour + position. Session live/dead/orphan, git staleness, dirty, unread, error, active tab, tab↔session binding, focused pane.
- **Tier 1** — `<Tooltip>` primitive (`@floating-ui/react`, 150ms hover delay). Full path, absolute timestamp, full commit SHA, tool input preview, branch + ahead/behind, role hint. HTML `title=` attributes are banned app-wide.
- **Tier 2** — context menu or embedded inspection inside the relevant pane. Full tool output, JSON tree, file trace, git log, correlation log. Never the Tier-1 tooltip.

When contributing, ask "which tier is this?" before picking a component.

## Shell

`[rail 36px] [sidebar 260–360px drag-resize] [work area 1fr]`.

- **Rail** is functional — a vertical strip of top-level scope sigils that
  scrolls the sidebar to a meta-repository or ungrouped repo. Meta-repository
  sigils aggregate unread state, dirty count, and worst member staleness. The
  rail also houses the pin toggle and command palette trigger.
- **Sidebar** is drag-resizable and persisted (`sulion.sidebar.width.v1`); pinned state persists in `sulion.sidebar.pinned.v1`.
  Open groups running sessions under thin repo headers; Sessions groups all
  sessions without repository tool sections; Full retains the complete tree.
  Desktop defaults to Sessions and mobile to Open, with separate persisted
  choices. Compact rows retain agent activity, workspace hints and unread
  markers, and expose a visible session action button. Search and New session
  stay above the scrolling list; Library collapses to one disclosure button.
  Session identities use the user name, then the agent focus, then the ID.
  The agent's current task sits on its own line beneath. Other navigation surfaces use the same primary-name priority.
- **Work area** keeps its existing two-pane split + tab strip. Terminal pane gets a 2px accent border when focused — xterm swallows keys, the frame tells you it's live.
- **Mobile** (<768px) hides the rail, keeps a hamburger top bar, and makes the sidebar a drawer. The work area is timeline-only; terminal tabs, terminal actions, display-mode controls, and the projection peek are desktop-only. Dynamic viewport units and safe-area insets keep the top bar, drawer, and prompt controls inside the usable screen.
  The drawer uses up to 94vw (420px maximum). Navigation, creation controls and
  session menus use 44px touch targets; input text stays at 16px to avoid mobile
  browser zoom.

No right-side inspector column. Reading surfaces (timeline TurnDetail, file body, diff hunks) stay embedded in their panes; overlays (ToolHoverCard, SubagentModal) stay transient.

## Primitives

Live in `frontend/src/components/ui/`. Re-export from `./ui` barrel.

- **Sigil** — 16×16 icon + tone/category modifier. Tier-0 on-screen status indicator.
- **Tooltip** — Tier-1 primitive.
- **Overlay** — modal or anchored transient frame with shared header, close
  control, and stacking styles. Modals close with Cmd/Ctrl-Shift-X.
- **CommandPalette** — Cmd/Ctrl-K. Entry for navigation and actions.
  An empty palette lists actions; sessions, meta-repos, repos, and plans appear
  as the user types. Cmd/Ctrl-M opens the Overview modal, which also hosts
  Metrics and Display settings.

Lane heights, numeric typography, panels, and tabs remain visual conventions,
implemented by their owning surfaces. The unused generic `Lane`, `Stat`,
`Panel`, and `Tab` components were removed; do not import them from `ui`.

## Display and timeline controls

Desktop offers split, terminal-only, and timeline-only modes. Cmd/Ctrl-Shift-D
cycles them, Cmd/Ctrl-Shift-E peeks at the hidden projection, and
Cmd/Ctrl-Shift-B toggles the sidebar. Layout changes preserve live tab hosts.
Mobile fixes the effective mode to timeline-only without changing the stored
desktop preference.

Timeline settings open from the prompt-bar toolbar: shared filters, text size,
and list/grid/hidden turn navigation. Grid mode exposes a separate turn-grid
flyout. The Follow latest arrow beside settings uses the same pressed color.
The reload arrow next to the timeline counts fetches that pane's turn list
and rereads the selected turn from the beginning. It preserves the draft,
filters and follow setting and leaves other tabs open.
The pinned prompt header shows start time, duration and last reply when
available. The timestamps chip beside the speakers controls a small clock
in the left gutter beside each timed assistant reply. Hover or focus to
preview timing details and click or tap to pin them. Toggling the clocks
preserves line wrapping and message height. Tool rows and thinking blocks
keep their existing layout.
These preferences apply to all timelines. Selected turns and open
flyouts remain local. Flyouts use anchor positioning on wider screens and a
bottom sheet on narrow screens. Terminal text size is independent.

Long turn prompts start with a 240-character preview and an ellipsis;
Show full prompt and Show less toggle the complete Markdown. On mobile,
tapping or holding assistant text opens a full-screen Turn output modal.
The Full screen button also opens it from any viewport. The reader reuses
the turn renderer and shared Overlay, preserves tool expansion and reading
position, and closes with its close button or Cmd/Ctrl-Shift-X.

## Motion

- `--dur-0 80ms` — hover, press tint, chevron rotate
- `--dur-1 160ms` — panel slide, drawer
- `--dur-2 240ms` — overlay enter
- `--ease cubic-bezier(.4,0,.2,1)` — standard
- `--pulse 2s infinite` — reserved for stale-red and unread only
- `prefers-reduced-motion` kills `--dur-2` and the pulse

No other motion. A transition that isn't communicating state shouldn't exist.

## Focus

`outline: 2px solid var(--accent); outline-offset: 2px` applied globally via `:focus-visible`. Never removed without replacement. Terminal pane shows an accent border when focused because its child is a canvas that can't take outlines.

## Deferred

Kept explicitly off-ramp so the shape can hold. File a ticket before adding.

- Light theme (palette is OKLCH-ready — mechanical to add)
- Per-user token overrides
- Work-area column reconfiguration beyond the existing horizontal split
- Per-tool-type icons in TurnRow (ship category-level sigils first, add per-tool only if ambiguous at a glance)
- Radial menus
- Additional keyboard navigation beyond the palette, Overview, and shipped
  display/sidebar/peek shortcuts
