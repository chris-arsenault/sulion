-- Maintenance bots: persistent Sulion notifications, repo mute settings,
-- maintenance run history + circuit breakers, and Brain-driven ecosystem
-- propagation rollouts with canary tracking.

ALTER TABLE brain_cognition_sessions
    DROP CONSTRAINT IF EXISTS brain_cognition_sessions_kind_check;

ALTER TABLE brain_cognition_sessions
    ADD CONSTRAINT brain_cognition_sessions_kind_check CHECK (kind IN (
        'reflection', 'investigation', 'synthesis', 'verification', 'consolidation', 'maintenance'
    ));

CREATE TABLE notifications (
    id UUID PRIMARY KEY,
    kind TEXT NOT NULL,
    severity TEXT NOT NULL CHECK (severity IN ('info', 'warning', 'action_required')),
    repo_name TEXT,
    workspace_id UUID REFERENCES workspaces(id) ON DELETE SET NULL,
    session_uuid UUID REFERENCES claude_sessions(session_uuid) ON DELETE SET NULL,
    run_url TEXT,
    brain_memory_id UUID REFERENCES brain_memories(id) ON DELETE SET NULL,
    title TEXT NOT NULL,
    summary TEXT NOT NULL,
    details_json JSONB NOT NULL DEFAULT '{}'::jsonb,
    dedupe_key TEXT,
    state TEXT NOT NULL DEFAULT 'open' CHECK (state IN ('open', 'acknowledged', 'resolved', 'dismissed')),
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    resolved_at TIMESTAMPTZ
);

CREATE UNIQUE INDEX notifications_open_dedupe_idx
    ON notifications (dedupe_key)
    WHERE dedupe_key IS NOT NULL AND state IN ('open', 'acknowledged');

CREATE INDEX notifications_state_updated_idx
    ON notifications (state, updated_at DESC);

CREATE INDEX notifications_repo_idx
    ON notifications (repo_name, updated_at DESC)
    WHERE repo_name IS NOT NULL;

CREATE TABLE maintenance_repo_settings (
    repo_name TEXT PRIMARY KEY,
    muted BOOLEAN NOT NULL DEFAULT FALSE,
    mute_reason TEXT,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE TABLE maintenance_runs (
    id UUID PRIMARY KEY,
    bot_kind TEXT NOT NULL CHECK (bot_kind IN (
        'package_updates', 'ci_heal', 'stale_deploy', 'ecosystem_port'
    )),
    repo_name TEXT NOT NULL,
    trigger_reason TEXT NOT NULL,
    trigger_key TEXT NOT NULL,
    workspace_id UUID REFERENCES workspaces(id) ON DELETE SET NULL,
    cognition_session_uuid UUID REFERENCES claude_sessions(session_uuid) ON DELETE SET NULL,
    job_id BIGINT,
    status TEXT NOT NULL CHECK (status IN (
        'running', 'pushed', 'no_changes', 'blocked', 'failed', 'dispatched'
    )),
    base_sha TEXT,
    head_sha TEXT,
    pushed_sha TEXT,
    actions_run_url TEXT,
    actions_outcome TEXT CHECK (actions_outcome IS NULL OR actions_outcome IN (
        'pending', 'succeeded', 'failed'
    )),
    blocked_reason TEXT,
    summary TEXT,
    details_json JSONB NOT NULL DEFAULT '{}'::jsonb,
    started_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    finished_at TIMESTAMPTZ
);

CREATE INDEX maintenance_runs_repo_started_idx
    ON maintenance_runs (repo_name, started_at DESC);

CREATE INDEX maintenance_runs_kind_started_idx
    ON maintenance_runs (bot_kind, started_at DESC);

CREATE INDEX maintenance_runs_pushed_idx
    ON maintenance_runs (finished_at DESC)
    WHERE status = 'pushed';

CREATE INDEX maintenance_runs_pending_actions_idx
    ON maintenance_runs (repo_name, finished_at DESC)
    WHERE actions_outcome = 'pending';

CREATE TABLE maintenance_rollouts (
    id UUID PRIMARY KEY,
    brain_memory_id UUID REFERENCES brain_memories(id) ON DELETE SET NULL,
    source_repo TEXT NOT NULL,
    source_commit TEXT,
    title TEXT NOT NULL,
    summary TEXT NOT NULL,
    instructions TEXT NOT NULL,
    applicability_tags TEXT[] NOT NULL DEFAULT '{}',
    status TEXT NOT NULL DEFAULT 'canary' CHECK (status IN (
        'canary', 'active', 'paused', 'completed', 'canceled'
    )),
    canary_repo TEXT,
    canary_run_id UUID REFERENCES maintenance_runs(id) ON DELETE SET NULL,
    canary_verified_at TIMESTAMPTZ,
    pause_reason TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX maintenance_rollouts_status_idx
    ON maintenance_rollouts (status, updated_at DESC);

CREATE UNIQUE INDEX maintenance_rollouts_memory_active_idx
    ON maintenance_rollouts (brain_memory_id)
    WHERE brain_memory_id IS NOT NULL AND status IN ('canary', 'active', 'paused');

CREATE TABLE maintenance_rollout_targets (
    rollout_id UUID NOT NULL REFERENCES maintenance_rollouts(id) ON DELETE CASCADE,
    repo_name TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending' CHECK (status IN (
        'pending', 'in_progress', 'adopted', 'not_applicable', 'blocked', 'failed'
    )),
    is_canary BOOLEAN NOT NULL DEFAULT FALSE,
    run_id UUID REFERENCES maintenance_runs(id) ON DELETE SET NULL,
    adopted_sha TEXT,
    note TEXT,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (rollout_id, repo_name)
);

CREATE INDEX maintenance_rollout_targets_pending_idx
    ON maintenance_rollout_targets (rollout_id, status, repo_name);
