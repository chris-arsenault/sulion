-- The ingester confirms the final byte after closure, including on restart.
ALTER TABLE ingester_state
    ADD COLUMN closed_eof_at timestamptz,
    ADD COLUMN topic_retry_after timestamptz;

CREATE TABLE session_topics (
    session_uuid uuid NOT NULL REFERENCES claude_sessions(session_uuid) ON DELETE CASCADE,
    generation uuid NOT NULL,
    revision bigint NOT NULL,
    first_turn int NOT NULL CHECK (first_turn > 0),
    last_turn int NOT NULL CHECK (last_turn >= first_turn),
    turn_ids bigint[] NOT NULL CHECK (cardinality(turn_ids) = last_turn - first_turn + 1),
    subject text NOT NULL CHECK (length(subject) BETWEEN 1 AND 500),
    embedding vector(768),
    embedding_model text,
    PRIMARY KEY (session_uuid, first_turn)
);

-- The same freshness rules apply to claiming, publishing and searching.
CREATE VIEW closed_topic_sessions AS
SELECT cs.session_uuid, cs.parent_session_uuid, cs.agent, p.id AS pty_session_id, p.repo, p.ended_at,
       s.generation, s.revision, s.projection_version, s.projected_through, s.latest_event_at,
       cs.purged_at IS NOT NULL AS archived, i.closed_eof_at
FROM claude_sessions cs
JOIN pty_sessions p ON p.id = cs.pty_session_id
JOIN timeline_session_state s USING (session_uuid)
JOIN ingester_state i USING (session_uuid)
WHERE p.state IN ('dead', 'deleted')
  AND i.closed_eof_at >= p.ended_at
  AND s.turn_count > 0
  AND (cs.purged_at IS NOT NULL OR s.projection_version > 0);
