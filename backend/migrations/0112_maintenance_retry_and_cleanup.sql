-- Maintenance bot retry requests and `'retried'` run status so explicit
-- operator retries clear dedupe/breaker locks without deleting run history.

ALTER TABLE maintenance_runs
    DROP CONSTRAINT IF EXISTS maintenance_runs_status_check;

ALTER TABLE maintenance_runs
    ADD CONSTRAINT maintenance_runs_status_check CHECK (status IN (
        'running', 'pushed', 'no_changes', 'blocked', 'failed', 'dispatched', 'retried'
    ));

CREATE TABLE maintenance_retry_requests (
    id UUID PRIMARY KEY,
    bot_kind TEXT NOT NULL CHECK (bot_kind IN (
        'package_updates', 'ci_heal', 'ecosystem_port'
    )),
    repo_name TEXT NOT NULL,
    notification_id UUID REFERENCES notifications(id) ON DELETE SET NULL,
    prior_run_id UUID REFERENCES maintenance_runs(id) ON DELETE SET NULL,
    run_url TEXT,
    requested_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    started_at TIMESTAMPTZ,
    completed_at TIMESTAMPTZ,
    error TEXT
);

CREATE INDEX maintenance_retry_requests_pending_idx
    ON maintenance_retry_requests (requested_at ASC)
    WHERE started_at IS NULL AND completed_at IS NULL;
