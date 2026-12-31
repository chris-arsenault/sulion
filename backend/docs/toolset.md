# Sulion PTY Toolset

This file is baked into the Sulion backend image at `/opt/sulion/docs/toolset.md`.
It lives outside `/home/sulion`, so it is not hidden by the workspace bind mount and
updates whenever the image updates.

## Shell

PTY sessions run as user `sulion` in `/home/sulion`. The workspace and repos are
bind-mounted there, so user state persists across image updates.

Useful defaults:

- `/opt/sulion/bin` is on `PATH`.
- `~/.local/bin` is on `PATH` before system paths.
- `sudo` is installed for the `sulion` user without a password.

Use `sudo` only for container-local package or file work. Host resources are not
available unless compose explicitly mounts them.

## Docker

The `docker` wrapper follows `SULION_DOCKER_MODE`:

- On the dedicated development node, `direct` mode uses the host Docker daemon.
  Standard Docker, Compose, BuildKit, bind mounts, and local test stacks are
  available from the PTY.
- In portable brokered deployments, commands go through Sulion's constrained
  runner and remain subject to its command and container policy.

## Agent Shortcuts

Sulion installs executable wrapper shortcuts for agent sessions:

```sh
cl
co
fugu
sulion-agy
```

They expand to Sulion-managed agent launchers:

- `cl`: Claude Code with Sulion correlation hooks
- `co`: Codex with Sulion correlation hooks
- `fugu`: Codex running Sakana's Fugu model (`codex-fugu`) with Sulion
  correlation hooks
- `sulion-agy`: Google Antigravity CLI with Sulion conversation and activity
  reporting

Use the wrappers to associate the agent conversation with its Sulion terminal.

Antigravity is also available in the session creation and timeline launch
controls. Complete Google's sign-in in the terminal on first use. Choose a
model with `/model` in a running session, or use `agy models` to list choices
and `sulion-agy --model <name>` to select one at launch. For a saved
conversation, run `sulion-agy --conversation <uuid>`. Managed launches use a
session-only title command for reporting.

## Agent CLI Updates

`claude` resolves to `~/.local/bin/claude`, a symlink into
`~/.local/share/claude/versions/`. Both sit on the workspace dataset and belong
to `sulion`, so Claude Code's own updater upgrades in place: it runs in the
background during sessions and on `claude update`, and never needs `sudo`. The
image only seeds a first version into an empty home. Do not
`npm install -g @anthropic-ai/claude-code`: a root-owned npm copy cannot
upgrade itself from a PTY and shadows the self-updating one.

Codex upgrades itself the same way, into `~/.codex/packages` with a
`~/.local/bin/codex` link. The npm copy in the image is the first-run fallback.

The toolset image carries a checksum-verified Antigravity CLI. At startup,
the entrypoint seeds `~/.local/bin/agy` if the home lacks a working copy.
The user-owned binary and state persist across image rolls. Run `agy update`
to update the installed copy.

## Workspaces

Sulion may start a PTY in either the canonical repo checkout or an isolated Git
worktree branch. Check the current binding with:

```sh
sulion workspace status
```

The shell also exposes:

```text
SULION_WORKSPACE_KIND=main|worktree
SULION_WORKSPACE_PATH=<current checkout>
SULION_CANONICAL_REPO=<main checkout>
SULION_BRANCH=<current branch>
SULION_BASE_REF=<branch/ref used to create this workspace>
SULION_BASE_SHA=<base commit>
SULION_MERGE_TARGET=<intended integration target>
```

An isolated workspace is a real Git worktree. Use normal Git commands inside it.
From the canonical checkout, `git worktree list` shows active Sulion worktrees
and their branches for merge/fast-forward work.

## Session names

In a managed PTY, run `sulion name "<what this session is for>"` once the
purpose is clear, before substantial investigation or implementation. The first
name in a conversation is the session focus. Every later `sulion name` sets the
current task shown beneath it, so update it freely as work moves on. Run
`sulion name --focus "<new purpose>"` only when the session's purpose changes;
committing, testing, and fixing CI are tasks. Name the work, not the model or
session ID. Do this for small tasks too, even when the user supplied a label;
it does not require permission or a published plan. A new conversation in the
same terminal starts unnamed. Agent names never overwrite the user label.

## Published plans and activity

Sulion published plans are durable, repo-scoped phase summaries for the user.
They do not replace your detailed internal plan. Use them when work should
remain visible across turns or terminals:

```sh
sulion plan start "Feature name" \
  --summary "Short purpose" \
  --phase "Backend|Schema and commands" \
  --phase "Frontend|Workspace and overview" \
  --phase "Verify|Tests and docs"
sulion plan phase set 1 completed --note "API complete"
sulion plan phase set 2 in_progress
sulion plan phase set 3 --title "Renamed phase" --description "Revised scope"
sulion plan current
sulion plan close --completed
```

The new plan attaches to the current PTY. Most later commands infer that
attachment. Run `sulion plan help` for attach/detach, pause, history, selecting
plans by title, and JSON output. Use `sulion plan diagram list` to find saved
Arconis diagrams and `sulion plan help diagram` to register or attach them.

Use `sulion dataset list` in a product checkout to find structured design
documents. `sulion dataset schema PATH` shows fields and keys.
`sulion dataset read PATH --missing FIELD` finds gaps, and
`sulion dataset set PATH 'key=value' 'field=value'` edits one row. Repeat
`--row` to edit several together. See `sulion dataset help` for schema
definition, CSV/JSONL import and export, and filters. Use
`sulion dataset delete PATH` to remove a document and its rows. Use
`sulion upload SOURCE DESTINATION` to install a local file in the checkout.

For source navigation, use `sulion-code pack PATH block=LINE`,
`sulion-code locate 'behavior'`, and `sulion-code diagnostics PATH:1`.
Use `sulion-code prepare PATH SNAPSHOT '[{"block":7,"new":"..."}]'` for a
whole block starting on line 7, or supply `start` and `end` for a range.
Apply the returned proposal through the native editor. `sulion artifact` reads
JSON, SQLite and archive members.
`sulion profile` reads sampled stacks and `sulion debug` opens a DAP adapter.
`sulion job events NAME --follow --after SEQUENCE` streams the next records
through exit. For one background notification, use `sulion job wait NAME match --after SEQUENCE`.
`sulion ci` reads Actions jobs for a commit and `sulion conflict` selects a conflict region.
`sulion-retrieve operation SESSION TURN NUMBER` reopens a recorded result.
Use `sulion-retrieve search 'phrase' --include user-only` for original prompts.


Write short guidance from the request with `--outcome`, repeatable `--principle`,
and repeatable `--assumption` on `start`, `branch`, or `update`. State the user
benefit, decision rules with reasons, and beliefs that evidence could invalidate.
At phase start, on resume, and when evidence contradicts the approach, read
`sulion plan current` and relevant source material. It shows live ancestor
guidance before the phases. Check the next step against the outcome and
principles, revise steps when justified, and explain consequential deviations.
Ask before changing user requirements or agreed architectural boundaries.
Updates replace supplied lists; omitted fields stay unchanged. Use
`--clear-principles` or `--clear-assumptions` to clear lists. `history` retains
before/after guidance values.

Operational activity is separate from plan progress. Lifecycle hooks report
routine working/awaiting state automatically. Publish explicit attention only
when useful:

```sh
sulion activity working "Implementing the frontend"
sulion activity waiting --reason "Need a user decision"
sulion activity blocked --reason "External dependency unavailable"
sulion activity clear
```

Explicit waiting/blocked states stay visible until a later explicit transition.

## Retrieval

Sulion PTYs include an authenticated retrieval helper:

```sh
sulion-retrieve search "what were we changing" --limit 5
sulion-retrieve search "exec_command" --tools --tool-category utility
sulion-retrieve file-history backend/src/retrieval/search.rs
sulion-retrieve reindex --repo sulion --limit 500
```

Repo scope is the default and is inferred from `SULION_REPO_NAME` or the current
working directory. Tool usage is excluded by default; pass `--tools`,
`--include tool_result`, `--tool-category`, or `--tool-name` to opt in.

Use `--json` for machine-readable output.

## Credentials

Run any command that needs a secret through `with-cred`:

```sh
with-cred -- <command...>
```

- It injects the secrets that apply to this terminal into the command's
  environment only, not into the shell.
- The user grants secrets in the Sulion UI: to this terminal for a time or to
  this repository permanently, which apply to any command. The user can also
  make a secret a default for every terminal, but only for specific programs;
  it is injected when the command is one of them and is ignored otherwise. A
  terminal or repository grant replaces a default value for the same variable.
- If nothing applies, or two grants of the same kind set one variable, it exits
  `66` with the broker's reason. A refusal means the user has not granted what
  this command needs: ask them.
- A credential with too little access fails at the remote service, for example
  with HTTP 403. Ask the user for the grant rather than retrying.

Do not try to fetch credentials from files, AWS SSM, or external vaults from a
PTY. Ask the user to enable the needed Sulion secret for the terminal.

## Python

Python 3.12 is available as `python3`. The image leaves Rocky's system Python
under `/usr/bin` intact for `dnf` and shadows PTY shells through
`/usr/local/bin/python3`.

Preferred project workflow:

```sh
uv sync
uv run <command>
uv add <package>
```

For one-off tools:

```sh
uvx <tool> [args...]
```

Image-level Python packages available without a project env:

- `Pillow`
- `rembg[cpu]`
- `click`
- `duckdb`

Do not assume pyenv is installed. Use `uv` for Python project environments and
tool execution.

## DuckDB

DuckDB is installed globally in two forms:

```sh
duckdb
python3 -c 'import duckdb; print(duckdb.__version__)'
```

Use the CLI for quick local queries and the Python binding for scripts or
notebooks that need embedded analytical queries without provisioning a server.

## JavaScript

Node and pnpm are installed globally.

Common commands:

```sh
pnpm install
pnpm exec <tool>
pnpm test
```

User-level global npm installs go under `~/.local` so they persist on the
workspace dataset and shadow system binaries only for that user.

## Rust

Rust is installed system-wide through rustup. Shells default to
[Ohm](https://github.com/astral-experiments/ohm), an experimental toolchain
fork built for fast incremental local builds, through `RUSTUP_TOOLCHAIN=ohm`.
Plain `cargo`, `rustc`, `rustfmt`, and `cargo clippy` run on Ohm; no `+ohm`
is needed. `RUSTUP_TOOLCHAIN` overrides `rust-toolchain.toml` pins.

The stable toolchain is installed beside it:

```text
stable-x86_64-unknown-linux-gnu
```

Ohm ships standard libraries for `x86_64-unknown-linux-gnu` and
`wasm32-unknown-unknown` only. `cargo` builds for any other target, including
`cargo xwin` and the preinstalled `x86_64-pc-windows-msvc` and
`aarch64-pc-windows-msvc` targets, run on stable automatically.
`rust-analyzer` always runs stable's component. To use stable for anything
else, name it: `cargo +stable-x86_64-unknown-linux-gnu test`. CI builds with
stable, so a stable run is the reference when Ohm and CI disagree. If another
named local toolchain is broken, use stable instead of debugging unrelated
rustup state.

Native builds have GCC, G++, binutils, Make, CMake and Ninja on `PATH`.
The threaded Emscripten build used by Vellum & Vector has SDK 6.0.10,
`nightly-2026-11-14` with `rust-src`, and `wasm-bindgen` 0.2.130.
`emcc`, `em++` and `wasm-bindgen` are available in a fresh shell.

## Nix

`nix` is installed single-user, with the store owned by `sulion` and flakes
enabled. It is here so the flake and NixOS modules under `nix/` can be checked
while editing them:

```sh
nix-instantiate --parse nix/modules/sulion-deployer.nix   # syntax, instant
nix flake check --no-build                                # full evaluation
```

`make validate-nix` remains the gate — it runs `flake check` inside
`nix/Dockerfile.check` on a pinned image, so it is reproducible in a way a
PTY's local install is not. Use the local `nix` for the fast loop and the make
target before you rely on the result.

There is no daemon (no systemd in these containers) and no channels
configured, so anything needing nixpkgs should go through the flake.

## .NET

`dotnet` is installed globally with SDKs for both repo families currently used
in the workspace:

- .NET 8
- .NET 10.0.100

`global.json` SDK resolution should work for projects pinned to either SDK.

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

For direct HTTP on the dedicated host, bind `0.0.0.0` on an available
port in 26001–26010. Use the host's `192.168.66.x` address from
`ip -4 -brief addr show scope global` in the link.

## Infrastructure

Terraform (`terraform`) and Kubernetes CLI (`kubectl`) are installed globally.

On the dedicated development node, `KUBECONFIG=/run/sulion/kubeconfig` is
pre-configured with read-only RBAC (`sulion-agent-reader`) against the
`ahara-nas` K3s cluster so you can inspect pods, logs, deployments, services,
and events directly (`kubectl get pods -A`, `kubectl logs ...`). Secrets and
mutating operations are denied by cluster RBAC.

Use repo-local Terraform commands from the repo that owns the infrastructure
configuration. Do not infer or fetch cloud credentials directly; use Sulion
credential grants when a command needs access.

## Containers

`docker` is a Sulion wrapper that sends a constrained command request to the
`sulion-runner` sidecar. The runner owns the host Docker socket; PTYs do not.

Use:

```sh
docker ps
docker build .
docker run --rm alpine:latest echo ok
docker compose up -d
docker-compose ps
```

The runner intentionally supports a narrow Docker CLI subset (`build`, `run`,
`ps`, `images`, `pull`, `logs`, `stop`, `rm`, `inspect`, `compose`, `version`).
Containers launched through `docker run` are always attached to the `sulion`
Docker network; caller-supplied network flags are rejected. The
`docker-compose` shim maps Compose's default network to the external `sulion`
network. The runner denies privileged runs, host namespaces, extra
capabilities, devices, bind mounts, and interactive `-it` sessions. If a
workflow needs broader container behavior, add it to the runner policy first
rather than bypassing the wrapper.

## Media

FFmpeg is installed globally:

```sh
ffmpeg -version
ffprobe -version
```

## Other Tools

Common tools installed in the image:

- `git`
- `git-lfs`
- `gh`
- `jq`
- `rg`
- `fd`
- `ffmpeg`
- `ffprobe`
- `vim`
- `nano`
- `less`
- `psql`
- `socat`
- `ssh`

Prefer `rg` for text search and `fd` or `rg --files` for file discovery.
