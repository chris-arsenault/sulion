# ADR 0036: Autonomous Maintenance Bots with Mechanical Push Gate and Sulion Notifications

- **Status:** Accepted
- **Date:** 2026-12-11

## Context

Maintaining dozens of active repositories on the development node requires recurring work that fits coding agents well: routine dependency updates, repairing stale or red `main` CI pipelines, exercising deployments that have not run recently, and propagating engineering improvements discovered in one repository (such as Cargo dev-profile speedups or Clippy threshold changes) across peer repositories.

Running autonomous edits that commit and push directly to `main` introduces real failure modes: clobbering uncommitted work in `/home/sulion/repos/<repo>`, touching non-personal/employer repositories (`excellaco/*`), pushing unverified or destructive changes (migrations, IAM/Terraform security changes, disabled tests, leaked tokens), infinite CI-retry loops, or sweeping a broken ecosystem change across every repository in one night.

## Decision

1. **Isolated `sulion-devenv` execution and worktrees:** Every maintenance run creates a fresh Git worktree branched from `origin/main` via `WorkspaceManager::create_worktree_from_ref_owned`, never modifying canonical checkouts. In direct-Docker mode, `sulion-node` executes signed-in `claude --print` inside the active `sulion-devenv` container (`docker exec -u sulion ... nice -n 10`) with a repo-scoped `secret_pty` credential and a private loopback `MaintenanceMcp` server. Every run pre-registers `brain_cognition_sessions (kind = 'maintenance')` so its transcript is observable in Sulion timelines while excluded from independent Brain reflection evidence.
2. **Rust-enforced mechanical push gate (`sulion maintenance push`):** The agent environment disables direct pushes (`remote.origin.pushurl=disabled://sulion-push-gate`). Instead, the live bot calls `sulion maintenance push` (up to 3 pushes per run), which runs `backend/src/maintenance/gate.rs` on `sulion-node` to verify a clean working tree, fast-forward ancestry from `origin/main`, recorded passing validation (`report-validation`) for the exact 40-char `HEAD` SHA, cumulative diff blast-radius limits (excluding lockfiles), forbidden paths (migrations, `.env`, key files), workflow privilege escalations, sensitive Terraform IAM/security/destroy changes, test/lint weakening, and secret patterns before executing `git push origin HEAD:refs/heads/main`. Because the bot stays alive in its worktree after pushing, it monitors remote GitHub Actions CI (`gh run list/watch`) and fixes CI failures directly in the same session before finishing.
3. **Persistent Sulion Notifications:** Whenever a bot requests human input (`request_attention`), trips a push-gate rule, or causes a post-push CI regression, Sulion preserves the isolated worktree and records a deduplicated `notifications` row surfaced in `GET /api/app-state` and the Rail Attention & Maintenance modal with one-click Diff view, Worktree Session launch, Actions link, and repo mute controls.
4. **Repository scope, circuit breakers, and canary rollouts:** Eligibility automatically scopes to active/deployed `chris-arsenault/*` repositories (deployed in `dora_deployments` or committed within 90 days) and excludes third-party orgs, dormant repos, muted repos, and repos with a live user PTY. Concurrency is serialized to 1 (`sulion/maintenance/worker` advisory lock), capped at 8 pushes/24h globally, and protected by a 24h per-repo circuit breaker (2 blocked/failed runs or any post-push CI regression). Brain reflection queues portable conventions via `propose_ecosystem_rollout` into a 1-repo canary gate that waits for green GitHub Actions CI before fanning out up to 3 repos per 24h.
5. **No feature flags:** The maintenance scheduler runs enabled by default in production node builds (skipped only under `cfg!(feature = "integration-tests")`).

## Alternatives Rejected

- **Running maintenance agents directly inside `sulion-node`:** Rejected because `sulion-node` intentionally lacks the development toolset (`cargo`, `pnpm`, `python3`, `docker`) owned by `sulion-devenv`.
- **Adding a new `DevenvLink` RPC for exec:** Rejected because running `sulion-devenv` containers preserve their original binary across node releases so user shells survive; `docker exec` works immediately without restarting live shells.
- **Letting agents run `git push` via prompt rules alone:** Rejected because prompt-only guardrails are unenforceable; mechanical push blocking + Rust diff inspection guarantees every push passes policy.
- **Blindly porting ecosystem changes to all repos at once:** Rejected in favor of a 1-repo green-CI canary gate plus 3-repos/24h pacing.

## Consequences

- Maintenance runs are isolated, inspectable in Sulion timelines, and safely interruptible via per-repo mute or rollout pause controls in the UI.
- Blocked runs leave actionable worktrees and notifications instead of silent failures or broken pushes to `main`.
- Brain reflection gains a direct, gated actuation path from learned engineering conventions to cross-repository adoption.
