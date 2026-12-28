# 0044. Development HTTPS on the dedicated node

Accepted, 2026-12-28

The owner wants trusted HTTPS links for LAN previews, minimal operator work,
and reuse across terminals. Per-process proxy entries require administrative
access to TrueNAS. Forwarding the whole namespace there would put a second
proxy on every request.

Run Caddy on the devbox. The gateway sends the dev subtree directly there.
Ahara Trust handles DNS validation and issues a separate certificate covering
the directory and one label below it. This keeps the shared household key
and DNS credentials off a machine running development code.

The host registry reserves a service name and path before a toolset launches
a process. The owning supervisor runs inside that toolset so it can use its
environment and identify the process that actually bound the port. The host
publishes loopback targets only. A lost owner removes its route. Applications
can require explicit port arguments or host allowlisting.

The shared Unix socket is available to the single devbox user. Caddy's
administrative socket and private key stay outside toolset mounts. The LAN
directory only exposes links. Browser management uses the existing authenticated
control API, personal PTY visibility and node channel. A preview itself has
the same LAN trust assumption as the direct development ports.
