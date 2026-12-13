---
name: sulion-session
description: Report a blocker or a needed user decision, clear an explicit activity state, or check the checkout in a managed Sulion terminal.
---

# Sulion terminal activity

The agent lifecycle normally reports working and idle states. Use
`sulion activity waiting --reason 'decision needed'` when user input or
permission is required, and `sulion activity blocked --reason 'specific blocker'`
for a concrete obstacle. Those states persist until an explicit
`sulion activity working 'resumed task'` or `sulion activity clear`. Use
`sulion activity status` to inspect the current report.

Use `sulion workspace status` when the repository, worktree, or workspace
binding is unclear. Plan progress is tracked separately with `sulion plan`.
