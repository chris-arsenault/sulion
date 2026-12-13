---
name: sulion-debug
description: Inspect execution with a workspace DAP adapter or identify hotspots in a recorded V8 CPU profile or macOS sample using Sulion.
---

# Sulion runtime inspection

For a recorded profile, run `sulion profile PATH --limit 10`. Read the result's
unit and stack frames. V8 weights are sampled self time in microseconds when
timing data is available, otherwise sample counts. macOS captures use sample
counts. Use source locations when supplied to follow the hot path.

For live inspection, start `sulion debug ADAPTER [ARGS...]` in a terminal tool
that can keep stdin open across calls. For example, use
`sulion debug gdb -q -nx -i=dap` with an installed GDB DAP adapter. Sulion
initializes the adapter and emits its responses and events as JSON lines.

Send one request object per line with `command` and optional `arguments`.
Use options documented by the installed adapter for launch or attach. With
GDB, send `launch`, `setBreakpoints`, then `configurationDone`. After a
`stopped` event, pass its thread ID to `stackTrace`, a returned frame ID to
`scopes`, and the `variablesReference` to `variables`. Use `continue` to
resume and `disconnect` to close the debugging session.
