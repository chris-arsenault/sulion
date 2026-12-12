-- Brain completion: active cognition observations, job schedules, semantic
-- reconciliation review log, recall effectiveness feedback, and native harness
-- instruction file links.

CREATE TABLE brain_observations (
    id UUID PRIMARY KEY,
    kind TEXT NOT NULL CHECK (kind IN ('repository_observation', 'execution_observation')),
    repository TEXT,
    commit_sha TEXT,
    dirty BOOLEAN NOT NULL DEFAULT FALSE,
    file_path TEXT,
    command TEXT,
    exit_code INT,
    summary TEXT NOT NULL CHECK (length(btrim(summary)) > 0),
    output_excerpt TEXT NOT NULL DEFAULT '',
    cognition_session_uuid UUID REFERENCES claude_sessions(session_uuid) ON DELETE SET NULL,
    inquiry_id UUID REFERENCES brain_inquiries(id) ON DELETE SET NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX brain_observations_repo_created_idx
    ON brain_observations (repository, created_at DESC)
    WHERE repository IS NOT NULL;

CREATE INDEX brain_observations_inquiry_idx
    ON brain_observations (inquiry_id, created_at DESC)
    WHERE inquiry_id IS NOT NULL;

-- Extend evidence CHECK constraints to accept repository_observation and execution_observation.
ALTER TABLE brain_evidence DROP CONSTRAINT IF EXISTS brain_evidence_check;
ALTER TABLE brain_evidence ADD CONSTRAINT brain_evidence_check CHECK (
    (source_kind = 'turn' AND source_id IS NOT NULL AND source_position IS NOT NULL
     AND block_ordinal IS NULL AND source_fingerprint IS NULL AND unavailable_reason IS NULL)
    OR (source_kind = 'block' AND source_id IS NOT NULL AND source_position IS NOT NULL
     AND block_ordinal IS NOT NULL AND source_fingerprint IS NOT NULL AND unavailable_reason IS NULL)
    OR (source_kind = 'plan_event' AND source_id IS NOT NULL AND source_position IS NOT NULL
     AND block_ordinal IS NULL AND source_fingerprint IS NULL AND unavailable_reason IS NULL)
    OR (source_kind = 'episode' AND source_id IS NOT NULL AND source_position IS NULL
     AND block_ordinal IS NULL AND source_fingerprint IS NULL AND unavailable_reason IS NULL)
    OR (source_kind = 'deployment' AND source_id IS NOT NULL AND source_position IS NULL
     AND block_ordinal IS NULL AND source_fingerprint IS NULL AND unavailable_reason IS NULL)
    OR (source_kind = 'memory' AND source_id IS NOT NULL AND source_position IS NOT NULL
     AND block_ordinal IS NULL AND source_fingerprint IS NULL AND unavailable_reason IS NULL)
    OR (source_kind IN ('repository_observation', 'execution_observation')
     AND source_id IS NOT NULL AND source_position IS NULL
     AND block_ordinal IS NULL AND source_fingerprint IS NULL AND unavailable_reason IS NULL)
    OR (source_kind = 'unavailable' AND num_nonnulls(source_id, source_position, block_ordinal, source_fingerprint) = 0
     AND unavailable_reason IS NOT NULL AND length(btrim(unavailable_reason)) > 0)
);

ALTER TABLE brain_episode_evidence DROP CONSTRAINT IF EXISTS brain_episode_evidence_check;
ALTER TABLE brain_episode_evidence ADD CONSTRAINT brain_episode_evidence_check CHECK (
    (source_kind = 'turn' AND source_id IS NOT NULL AND source_position IS NOT NULL
     AND block_ordinal IS NULL AND source_fingerprint IS NULL AND unavailable_reason IS NULL)
    OR (source_kind = 'block' AND source_id IS NOT NULL AND source_position IS NOT NULL
     AND block_ordinal IS NOT NULL AND source_fingerprint IS NOT NULL AND unavailable_reason IS NULL)
    OR (source_kind = 'plan_event' AND source_id IS NOT NULL AND source_position IS NOT NULL
     AND block_ordinal IS NULL AND source_fingerprint IS NULL AND unavailable_reason IS NULL)
    OR (source_kind = 'deployment' AND source_id IS NOT NULL AND source_position IS NULL
     AND block_ordinal IS NULL AND source_fingerprint IS NULL AND unavailable_reason IS NULL)
    OR (source_kind = 'memory' AND source_id IS NOT NULL AND source_position IS NOT NULL
     AND block_ordinal IS NULL AND source_fingerprint IS NULL AND unavailable_reason IS NULL)
    OR (source_kind IN ('repository_observation', 'execution_observation')
     AND source_id IS NOT NULL AND source_position IS NULL
     AND block_ordinal IS NULL AND source_fingerprint IS NULL AND unavailable_reason IS NULL)
    OR (source_kind = 'unavailable' AND num_nonnulls(source_id, source_position, block_ordinal, source_fingerprint) = 0
     AND unavailable_reason IS NOT NULL AND length(btrim(unavailable_reason)) > 0)
);

ALTER TABLE brain_inquiry_evidence DROP CONSTRAINT IF EXISTS brain_inquiry_evidence_check;
ALTER TABLE brain_inquiry_evidence ADD CONSTRAINT brain_inquiry_evidence_check CHECK (
    (source_kind = 'turn' AND source_id IS NOT NULL AND source_position IS NOT NULL
     AND block_ordinal IS NULL AND source_fingerprint IS NULL AND unavailable_reason IS NULL)
    OR (source_kind = 'block' AND source_id IS NOT NULL AND source_position IS NOT NULL
     AND block_ordinal IS NOT NULL AND source_fingerprint IS NOT NULL AND unavailable_reason IS NULL)
    OR (source_kind = 'plan_event' AND source_id IS NOT NULL AND source_position IS NOT NULL
     AND block_ordinal IS NULL AND source_fingerprint IS NULL AND unavailable_reason IS NULL)
    OR (source_kind = 'episode' AND source_id IS NOT NULL AND source_position IS NULL
     AND block_ordinal IS NULL AND source_fingerprint IS NULL AND unavailable_reason IS NULL)
    OR (source_kind = 'deployment' AND source_id IS NOT NULL AND source_position IS NULL
     AND block_ordinal IS NULL AND source_fingerprint IS NULL AND unavailable_reason IS NULL)
    OR (source_kind = 'memory' AND source_id IS NOT NULL AND source_position IS NOT NULL
     AND block_ordinal IS NULL AND source_fingerprint IS NULL AND unavailable_reason IS NULL)
    OR (source_kind IN ('repository_observation', 'execution_observation')
     AND source_id IS NOT NULL AND source_position IS NULL
     AND block_ordinal IS NULL AND source_fingerprint IS NULL AND unavailable_reason IS NULL)
    OR (source_kind = 'unavailable' AND num_nonnulls(source_id, source_position, block_ordinal, source_fingerprint) = 0
     AND unavailable_reason IS NOT NULL AND length(btrim(unavailable_reason)) > 0)
);

-- Durable cognition schedules — all enabled by default, adjustable from Brain UI.
CREATE TABLE brain_job_schedules (
    job_kind TEXT PRIMARY KEY CHECK (job_kind IN (
        'reflection', 'reconciliation', 'investigation', 'synthesis'
    )),
    paused BOOLEAN NOT NULL DEFAULT FALSE,
    cadence_hours INT NOT NULL CHECK (cadence_hours >= 1 AND cadence_hours <= 720),
    trigger_requested_at TIMESTAMPTZ,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

INSERT INTO brain_job_schedules (job_kind, paused, cadence_hours)
VALUES
    ('reflection', FALSE, 24),
    ('reconciliation', FALSE, 24),
    ('investigation', FALSE, 6),
    ('synthesis', FALSE, 168)
ON CONFLICT (job_kind) DO NOTHING;

-- Pairs of memory revisions already compared during semantic reconciliation.
CREATE TABLE brain_reconciliation_reviews (
    left_memory_id UUID NOT NULL,
    left_revision BIGINT NOT NULL,
    right_memory_id UUID NOT NULL,
    right_revision BIGINT NOT NULL,
    outcome TEXT NOT NULL,
    reviewed_by TEXT NOT NULL,
    reviewed_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (left_memory_id, left_revision, right_memory_id, right_revision),
    CHECK (left_memory_id < right_memory_id)
);

-- Explicit learning-effectiveness feedback on recalled memory revisions.
CREATE TABLE brain_recall_feedback (
    id UUID PRIMARY KEY,
    recall_event_id UUID REFERENCES brain_recall_events(id) ON DELETE SET NULL,
    memory_id UUID NOT NULL REFERENCES brain_memories(id) ON DELETE CASCADE,
    revision BIGINT NOT NULL,
    verdict TEXT NOT NULL CHECK (verdict IN (
        'helpful', 'exception', 'misapplied', 'ignored', 'retrieval_miss'
    )),
    note TEXT NOT NULL DEFAULT '',
    recorded_by TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX brain_recall_feedback_memory_idx
    ON brain_recall_feedback (memory_id, created_at DESC);

CREATE INDEX brain_recall_feedback_verdict_idx
    ON brain_recall_feedback (verdict, created_at DESC);

-- Deliberate provenance links between native harness instruction files
-- (CLAUDE.md, AGENTS.md, GEMINI.md) and Brain memories.
CREATE TABLE brain_harness_file_links (
    id UUID PRIMARY KEY,
    file_path TEXT NOT NULL,
    scope TEXT NOT NULL CHECK (scope IN ('global', 'repository')),
    repo_name TEXT,
    harness TEXT NOT NULL CHECK (harness IN ('claude', 'codex', 'antigravity', 'shared')),
    memory_id UUID REFERENCES brain_memories(id) ON DELETE SET NULL,
    direction TEXT NOT NULL CHECK (direction IN ('imported', 'published', 'linked')),
    content_sha256 TEXT NOT NULL,
    updated_by TEXT NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX brain_harness_file_links_path_idx
    ON brain_harness_file_links (file_path, updated_at DESC);
