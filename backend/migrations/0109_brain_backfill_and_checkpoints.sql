-- Reviewed checkpoints for plan changes and deployments, a singleton backward
-- backfill cursor for 14-day historical slices, and time-window indexes so
-- bounded lead queries stay fast across multi-month history.

CREATE TABLE brain_reviewed_plan_events (
    plan_id UUID NOT NULL,
    event_id BIGINT NOT NULL,
    reviewed_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    reflection_job_id BIGINT,
    PRIMARY KEY (plan_id, event_id)
);

CREATE TABLE brain_reviewed_deployments (
    deployment_id UUID NOT NULL PRIMARY KEY,
    reviewed_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    reflection_job_id BIGINT
);

CREATE TABLE brain_backfill_state (
    id BOOLEAN PRIMARY KEY DEFAULT TRUE CHECK (id),
    oldest_covered_at TIMESTAMPTZ NOT NULL,
    completed_at TIMESTAMPTZ,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS timeline_turns_end_ts_idx
    ON timeline_turns (end_timestamp DESC)
    WHERE NOT is_sidechain_turn;

CREATE INDEX IF NOT EXISTS plan_events_created_at_idx
    ON plan_events (created_at DESC, id DESC);
