---
name: sulion-jobs
description: Start, reuse, or manage Sulion dev servers for LAN HTTPS previews. Run workspace jobs and monitor readiness, output matches, or exit events.
---

# Sulion previews and workspace jobs

## HTTPS previews

For a browser preview on the Sulion devbox, run the project's dev command
through `sulion register process` from its checkout. Sulion chooses a port,
starts a background job, and prints the HTTPS URL. Check the intended page
over HTTPS and share the printed link. The [LAN directory](https://dev.local.ahara.io/)
lists active previews.

```sh
sulion register process -- pnpm dev
sulion register process docs -- python3 -m http.server '{port}' --bind 127.0.0.1 --directory dist
```

- Repeating the same checkout, name and path reuses the server across
  terminals. If it is still starting, check `sulion process list --json`.
  Use `--dup` before `--` only for an intentional second instance. It keeps
  the base hostname when free. Otherwise it adds a suffix starting at `-2`.
- If Sulion detects an unregistered server, confirm it serves this checkout
  and attach it with `sulion register process --port 5173` using its actual port.
  Never attach an agent control socket. Sulion rejects known agent listeners.
- Sulion sets `HOST=127.0.0.1` and `PORT` and handles plain Vite scripts.
  For subprojects, use `pnpm --dir frontend dev`, `pnpm -C frontend dev` or
  a single-package filter such as `pnpm --filter frontend dev` after `--`.
  If the job answers on the wrong port, pass `{port}` to the dev command.
  Trusted LAN clients can open previews without signing in. Serve only
  the intended files.
  Reserve raw LAN ports for explicit direct access requests.

Use `sulion process logs docs`, `sulion process restart docs` or
`sulion process stop docs` for the named example. Omit the name for the
checkout default. Repeat any `--path /api` used at registration.
`sulion process unregister` detaches an external server but stops a managed
job. Check ownership before interrupting a server another terminal is using.
See `/opt/sulion/docs/toolset.md` for more examples.

## Workspace job events

Use `sulion job --help`. Start `sulion job run NAME --ready REGEX --match REGEX
-- COMMAND ...` in the harness's background command tool. Use a fresh name
for each run and omit selectors you do not need. A readiness pattern should
match an observable signal from the process. Buffered output delays signals.

Use `sulion job wait NAME ready` or `sulion job wait NAME exit` for a single
event. Start the wait in the background when the harness can notify on
completion. Use `sulion job wait NAME match --after SEQUENCE` for the next
match after a processed event, or `sulion job events NAME --after SEQUENCE
--follow` to receive subsequent events through exit. Each subscriber has its
own cursor.

Use `sulion job tail NAME` for recent output and `sulion job events NAME` for
the event history. Check the exit event for the actual command outcome.
