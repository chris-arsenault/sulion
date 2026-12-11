ALTER TABLE repo_runtime_state ADD COLUMN repo_id UUID NOT NULL DEFAULT gen_random_uuid();
CREATE UNIQUE INDEX repo_runtime_state_id_idx ON repo_runtime_state (repo_id);

CREATE TABLE brain_memories (
    id UUID PRIMARY KEY,
    head_revision BIGINT NOT NULL CHECK (head_revision > 0)
);

CREATE TABLE brain_revisions (
    memory_id UUID NOT NULL REFERENCES brain_memories(id) ON DELETE CASCADE,
    revision BIGINT NOT NULL CHECK (revision > 0),
    kind TEXT NOT NULL CHECK (kind IN (
        'fact', 'lesson', 'pattern', 'antipattern', 'decision', 'guidance',
        'hypothesis', 'episode', 'blurb', 'procedure'
    )),
    title TEXT NOT NULL CHECK (length(btrim(title)) > 0),
    body TEXT NOT NULL CHECK (length(btrim(body)) > 0),
    authority TEXT NOT NULL CHECK (authority IN ('observation', 'inference', 'user', 'project')),
    mandatory BOOLEAN NOT NULL CHECK (NOT mandatory OR (kind = 'guidance' AND authority IN ('user', 'project'))),
    confidence REAL CHECK (confidence BETWEEN 0 AND 1),
    repository_id UUID,
    collection_id UUID,
    CHECK (num_nonnulls(repository_id, collection_id) <= 1),
    applicability TEXT[] NOT NULL DEFAULT '{}',
    state TEXT NOT NULL CHECK (state IN ('active', 'archived', 'invalidated')),
    valid_from TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    valid_until TIMESTAMPTZ CHECK (valid_until > valid_from),
    recorded_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    recorded_by TEXT NOT NULL,
    reflection_job_id BIGINT,
    change_reason TEXT,
    search_document TSVECTOR GENERATED ALWAYS AS (
        setweight(to_tsvector('simple', title), 'A') || to_tsvector('simple', body)
    ) STORED,
    PRIMARY KEY (memory_id, revision)
);

ALTER TABLE brain_memories ADD CONSTRAINT brain_head_revision_fk
    FOREIGN KEY (id, head_revision) REFERENCES brain_revisions(memory_id, revision)
    DEFERRABLE INITIALLY DEFERRED;

CREATE INDEX brain_revisions_search_idx ON brain_revisions USING gin (search_document);
CREATE INDEX brain_revisions_repo_idx ON brain_revisions (repository_id) WHERE repository_id IS NOT NULL;
CREATE INDEX brain_revisions_collection_idx ON brain_revisions (collection_id) WHERE collection_id IS NOT NULL;

CREATE TABLE brain_evidence (
    memory_id UUID NOT NULL,
    revision BIGINT NOT NULL,
    ordinal INT NOT NULL CHECK (ordinal >= 0),
    role TEXT NOT NULL CHECK (role IN (
        'support', 'contradiction', 'correction', 'verification', 'motivation', 'derivation'
    )),
    source_kind TEXT NOT NULL,
    -- Locators survive source deletion and can resolve again after a restore.
    source_id UUID,
    source_position BIGINT,
    block_ordinal INT,
    source_fingerprint BYTEA,
    unavailable_reason TEXT,
    PRIMARY KEY (memory_id, revision, ordinal),
    FOREIGN KEY (memory_id, revision) REFERENCES brain_revisions ON DELETE CASCADE,
    CHECK (
        (source_kind = 'turn' AND source_id IS NOT NULL AND source_position IS NOT NULL
         AND block_ordinal IS NULL AND source_fingerprint IS NULL AND unavailable_reason IS NULL)
        OR (source_kind = 'block' AND source_id IS NOT NULL AND source_position IS NOT NULL
         AND block_ordinal IS NOT NULL AND source_fingerprint IS NOT NULL AND unavailable_reason IS NULL)
        OR (source_kind = 'plan_event' AND source_id IS NOT NULL AND source_position IS NOT NULL
         AND block_ordinal IS NULL AND source_fingerprint IS NULL AND unavailable_reason IS NULL)
        OR (source_kind = 'unavailable' AND num_nonnulls(source_id, source_position, block_ordinal, source_fingerprint) = 0
         AND unavailable_reason IS NOT NULL AND length(btrim(unavailable_reason)) > 0)
    )
);

CREATE TABLE brain_relations (
    memory_id UUID NOT NULL,
    revision BIGINT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN (
        'equivalent', 'reinforces', 'complements', 'specializes', 'refines', 'contradicts', 'supersedes', 'derived_from'
    )),
    target_id UUID NOT NULL,
    target_revision BIGINT NOT NULL,
    PRIMARY KEY (memory_id, revision, kind, target_id, target_revision),
    FOREIGN KEY (memory_id, revision) REFERENCES brain_revisions ON DELETE CASCADE,
    FOREIGN KEY (target_id, target_revision) REFERENCES brain_revisions,
    CHECK ((memory_id, revision) <> (target_id, target_revision))
);

CREATE INDEX brain_relations_target_idx ON brain_relations (target_id, target_revision);

CREATE TABLE brain_embeddings (
    memory_id UUID NOT NULL,
    revision BIGINT NOT NULL,
    model TEXT NOT NULL,
    embedding VECTOR(768) NOT NULL,
    PRIMARY KEY (memory_id, revision, model),
    FOREIGN KEY (memory_id, revision) REFERENCES brain_revisions ON DELETE CASCADE
);

CREATE VIEW brain_canonical_blocks AS
SELECT b.session_uuid, b.byte_offset, b.ord,
       sha256(convert_to(jsonb_build_array(
           e.speaker, b.kind, b.text, b.tool_id, b.tool_name, b.tool_input, b.tool_output, b.is_error
       )::text, 'UTF8')) AS fingerprint,
       jsonb_build_object(
           'speaker', e.speaker, 'timestamp', e.timestamp, 'kind', b.kind,
           'text', b.text, 'tool_id', b.tool_id, 'tool_name', b.tool_name,
           'tool_input', b.tool_input, 'tool_output', b.tool_output, 'is_error', b.is_error
       ) AS content
FROM event_blocks b JOIN events e USING (session_uuid, byte_offset);
