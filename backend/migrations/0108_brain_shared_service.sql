-- First-class episodes, inquiries, recall delivery log, review checkpoints,
-- and cognition session tagging for the shared Brain service.

CREATE TABLE brain_episodes (
    id UUID PRIMARY KEY,
    title TEXT NOT NULL CHECK (length(btrim(title)) > 0),
    summary TEXT NOT NULL CHECK (length(btrim(summary)) > 0),
    repository_id UUID,
    collection_id UUID,
    CHECK (num_nonnulls(repository_id, collection_id) <= 1),
    state TEXT NOT NULL DEFAULT 'open' CHECK (state IN ('open', 'resolved', 'archived')),
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    recorded_by TEXT NOT NULL,
    reflection_job_id BIGINT,
    search_document TSVECTOR GENERATED ALWAYS AS (
        setweight(to_tsvector('simple', title), 'A') || to_tsvector('simple', summary)
    ) STORED
);

CREATE INDEX brain_episodes_search_idx ON brain_episodes USING gin (search_document);
CREATE INDEX brain_episodes_repo_idx ON brain_episodes (repository_id) WHERE repository_id IS NOT NULL;
CREATE INDEX brain_episodes_state_updated_idx ON brain_episodes (state, updated_at DESC);

CREATE TABLE brain_episode_evidence (
    episode_id UUID NOT NULL REFERENCES brain_episodes(id) ON DELETE CASCADE,
    ordinal INT NOT NULL CHECK (ordinal >= 0),
    role TEXT NOT NULL CHECK (role IN (
        'support', 'contradiction', 'correction', 'verification',
        'motivation', 'derivation', 'demonstration', 'invalidation'
    )),
    source_kind TEXT NOT NULL,
    source_id UUID,
    source_position BIGINT,
    block_ordinal INT,
    source_fingerprint BYTEA,
    unavailable_reason TEXT,
    note TEXT,
    added_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (episode_id, ordinal),
    CHECK (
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
        OR (source_kind = 'unavailable' AND num_nonnulls(source_id, source_position, block_ordinal, source_fingerprint) = 0
         AND unavailable_reason IS NOT NULL AND length(btrim(unavailable_reason)) > 0)
    )
);

CREATE TABLE brain_inquiries (
    id UUID PRIMARY KEY,
    question TEXT NOT NULL CHECK (length(btrim(question)) > 0),
    context TEXT NOT NULL DEFAULT '',
    priority TEXT NOT NULL DEFAULT 'normal' CHECK (priority IN ('low', 'normal', 'high')),
    status TEXT NOT NULL DEFAULT 'open' CHECK (status IN ('open', 'investigating', 'resolved', 'dismissed')),
    repository_id UUID,
    collection_id UUID,
    CHECK (num_nonnulls(repository_id, collection_id) <= 1),
    applicability TEXT[] NOT NULL DEFAULT '{}',
    resolution TEXT,
    resolved_memory_id UUID REFERENCES brain_memories(id) ON DELETE SET NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    resolved_at TIMESTAMPTZ,
    recorded_by TEXT NOT NULL,
    reflection_job_id BIGINT,
    search_document TSVECTOR GENERATED ALWAYS AS (
        setweight(to_tsvector('simple', question), 'A') || to_tsvector('simple', context)
    ) STORED
);

CREATE INDEX brain_inquiries_search_idx ON brain_inquiries USING gin (search_document);
CREATE INDEX brain_inquiries_open_idx ON brain_inquiries (status, priority, updated_at DESC);
CREATE INDEX brain_inquiries_repo_idx ON brain_inquiries (repository_id) WHERE repository_id IS NOT NULL;

CREATE TABLE brain_inquiry_evidence (
    inquiry_id UUID NOT NULL REFERENCES brain_inquiries(id) ON DELETE CASCADE,
    ordinal INT NOT NULL CHECK (ordinal >= 0),
    role TEXT NOT NULL CHECK (role IN (
        'support', 'contradiction', 'correction', 'verification',
        'motivation', 'derivation', 'demonstration', 'invalidation'
    )),
    source_kind TEXT NOT NULL,
    source_id UUID,
    source_position BIGINT,
    block_ordinal INT,
    source_fingerprint BYTEA,
    unavailable_reason TEXT,
    PRIMARY KEY (inquiry_id, ordinal),
    CHECK (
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
        OR (source_kind = 'unavailable' AND num_nonnulls(source_id, source_position, block_ordinal, source_fingerprint) = 0
         AND unavailable_reason IS NOT NULL AND length(btrim(unavailable_reason)) > 0)
    )
);

-- Extend brain_evidence to support demonstration/invalidation roles and
-- episode/deployment/memory locators.
ALTER TABLE brain_evidence DROP CONSTRAINT IF EXISTS brain_evidence_role_check;
ALTER TABLE brain_evidence DROP CONSTRAINT IF EXISTS brain_evidence_check;

ALTER TABLE brain_evidence ADD CONSTRAINT brain_evidence_role_check CHECK (role IN (
    'support', 'contradiction', 'correction', 'verification',
    'motivation', 'derivation', 'demonstration', 'invalidation'
));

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
    OR (source_kind = 'unavailable' AND num_nonnulls(source_id, source_position, block_ordinal, source_fingerprint) = 0
     AND unavailable_reason IS NOT NULL AND length(btrim(unavailable_reason)) > 0)
);

CREATE INDEX brain_evidence_source_idx
    ON brain_evidence (source_kind, source_id)
    WHERE source_id IS NOT NULL;

CREATE TABLE brain_recall_events (
    id UUID PRIMARY KEY,
    pty_session_id UUID REFERENCES pty_sessions(id) ON DELETE SET NULL,
    agent_session_uuid UUID REFERENCES claude_sessions(session_uuid) ON DELETE SET NULL,
    repository_id UUID,
    collection_id UUID,
    query_text TEXT,
    applicability TEXT[] NOT NULL DEFAULT '{}',
    recalled_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX brain_recall_events_session_idx
    ON brain_recall_events (agent_session_uuid, recalled_at DESC)
    WHERE agent_session_uuid IS NOT NULL;

CREATE TABLE brain_recall_event_revisions (
    recall_event_id UUID NOT NULL REFERENCES brain_recall_events(id) ON DELETE CASCADE,
    memory_id UUID NOT NULL,
    revision BIGINT NOT NULL,
    channel TEXT NOT NULL CHECK (channel IN ('mandatory', 'relevant')),
    score REAL,
    PRIMARY KEY (recall_event_id, memory_id, revision),
    FOREIGN KEY (memory_id, revision) REFERENCES brain_revisions ON DELETE CASCADE
);

CREATE TABLE brain_reviewed_turns (
    session_uuid UUID NOT NULL,
    turn_id BIGINT NOT NULL,
    end_timestamp TIMESTAMPTZ NOT NULL,
    event_count INTEGER NOT NULL,
    reviewed_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    reflection_job_id BIGINT,
    PRIMARY KEY (session_uuid, turn_id)
);

CREATE TABLE brain_cognition_sessions (
    session_uuid UUID PRIMARY KEY REFERENCES claude_sessions(session_uuid) ON DELETE CASCADE,
    job_id BIGINT,
    kind TEXT NOT NULL CHECK (kind IN (
        'reflection', 'investigation', 'synthesis', 'verification', 'consolidation'
    )),
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
