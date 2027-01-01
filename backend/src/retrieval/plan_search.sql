WITH query AS (
    SELECT plainto_tsquery('simple', $1) AS terms
), catalog AS MATERIALIZED (
    SELECT * FROM visible_plans($9) p WHERE $2::TEXT IS NULL OR p.repo_name = $2
), links AS MATERIALIZED (
    SELECT p.id AS plan_id, s.phase_id, s.session_uuid, s.turn_id
    FROM catalog p
    CROSS JOIN LATERAL plan_turn_provenance(p.id) s
    JOIN visible_sessions($9) vs ON vs.session_uuid = s.session_uuid
    WHERE $3::UUID IS NULL OR s.session_uuid = $3
    GROUP BY p.id, s.phase_id, s.session_uuid, s.turn_id
), documents AS (
    SELECT p.id AS plan_id,
           NULL::UUID AS phase_id,
           'plan_lexical'::TEXT AS matched_via,
           setweight(to_tsvector('simple', left(p.title, 65536)), 'A') ||
           to_tsvector('simple', left(concat_ws(' ', p.summary, p.outcome,
               array_to_string(p.principles, ' '), array_to_string(p.assumptions, ' '),
               p.authoring->>'technical_details'), 65536)) ||
           CASE WHEN octet_length(active_entries.payload::TEXT) <= 150000
                THEN jsonb_to_tsvector('simple', active_entries.payload, '["string"]')
                ELSE to_tsvector('simple', left(active_entries.payload::TEXT, 65536))
           END AS body
    FROM catalog p
    CROSS JOIN LATERAL (
        SELECT COALESCE(
            (SELECT jsonb_agg(e)
               FROM jsonb_array_elements(
                   CASE WHEN jsonb_typeof(p.authoring->'entries') = 'array'
                        THEN p.authoring->'entries'
                        ELSE '[]'::jsonb
                   END
               ) e
              WHERE NOT COALESCE((e->>'retired')::BOOLEAN, FALSE)),
            '[]'::jsonb
        ) || p.boundaries AS payload
    ) active_entries
    WHERE ($3 IS NULL
           OR EXISTS (SELECT 1 FROM links l WHERE l.plan_id = p.id)
           OR (p.created_by_agent_session_uuid = $3
               AND EXISTS (SELECT 1 FROM visible_sessions($9) vs WHERE vs.session_uuid = $3)))
      AND ($4::TIMESTAMPTZ IS NULL OR p.updated_at >= $4)
      AND ($5::TIMESTAMPTZ IS NULL OR p.updated_at <= $5)
      AND (($7::TEXT IS NULL AND $8::TEXT IS NULL) OR EXISTS (
           SELECT 1 FROM links l
           JOIN timeline_turns tt ON tt.session_uuid = l.session_uuid AND tt.turn_id = l.turn_id
           JOIN claude_sessions s ON s.session_uuid = l.session_uuid
           LEFT JOIN agent_session_metadata asm ON asm.session_uuid = s.session_uuid
           WHERE l.plan_id = p.id
             AND ($3 IS NULL OR l.session_uuid = $3)
             AND ($4::TIMESTAMPTZ IS NULL OR tt.end_timestamp >= $4)
             AND ($5::TIMESTAMPTZ IS NULL OR tt.start_timestamp <= $5)
             AND ($7 IS NULL OR s.agent = $7)
             AND ($8 IS NULL OR asm.model = $8)
      ))
    UNION ALL
    SELECT p.id,
           ph.id,
           'phase_lexical'::TEXT,
           setweight(to_tsvector('simple', left(ph.title, 65536)), 'A') ||
           to_tsvector('simple', left(concat_ws(' ', ph.description, ph.status_note), 65536)) ||
           CASE WHEN octet_length(COALESCE(p.authoring->'phases'->ph.id::TEXT, '{}'::jsonb)::TEXT) <= 150000
                THEN jsonb_to_tsvector('simple', COALESCE(p.authoring->'phases'->ph.id::TEXT, '{}'::jsonb), '["string"]')
                ELSE to_tsvector('simple', left(COALESCE(p.authoring->'phases'->ph.id::TEXT, '{}'::jsonb)::TEXT, 65536))
           END
    FROM catalog p JOIN plan_phases ph ON ph.plan_id = p.id
    WHERE ph.retired_at IS NULL
      AND ($3 IS NULL OR EXISTS (SELECT 1 FROM links l WHERE l.phase_id = ph.id))
      AND ($4 IS NULL OR ph.updated_at >= $4)
      AND ($5 IS NULL OR ph.updated_at <= $5)
      AND (($7::TEXT IS NULL AND $8::TEXT IS NULL) OR EXISTS (
           SELECT 1 FROM links l
           JOIN timeline_turns tt ON tt.session_uuid = l.session_uuid AND tt.turn_id = l.turn_id
           JOIN claude_sessions s ON s.session_uuid = l.session_uuid
           LEFT JOIN agent_session_metadata asm ON asm.session_uuid = s.session_uuid
           WHERE l.plan_id = p.id
             AND ($3 IS NULL OR l.session_uuid = $3)
             AND ($4::TIMESTAMPTZ IS NULL OR tt.end_timestamp >= $4)
             AND ($5::TIMESTAMPTZ IS NULL OR tt.start_timestamp <= $5)
             AND ($7 IS NULL OR s.agent = $7)
             AND ($8 IS NULL OR asm.model = $8)
      ))
), prompts AS (
    SELECT l.*, to_tsvector('simple', left(t.user_prompt_text, 65536)) AS body
    FROM links l JOIN timeline_turns t USING (session_uuid, turn_id)
    JOIN claude_sessions s ON s.session_uuid = t.session_uuid
    LEFT JOIN agent_session_metadata asm ON asm.session_uuid = t.session_uuid
    WHERE t.user_prompt_text IS NOT NULL
      AND ($4 IS NULL OR t.start_timestamp >= $4)
      AND ($5 IS NULL OR t.start_timestamp <= $5)
      AND ($7 IS NULL OR s.agent = $7)
      AND ($8 IS NULL OR asm.model = $8)
), matches AS (
    SELECT d.plan_id, d.phase_id, NULL::UUID AS agent_session_uuid, NULL::BIGINT AS turn_id,
           ts_rank_cd(d.body, q.terms, 32)::REAL AS score, 1 AS priority, d.matched_via
    FROM documents d CROSS JOIN query q
    WHERE d.body @@ q.terms
    UNION ALL
    SELECT p.plan_id, p.phase_id, p.session_uuid, p.turn_id,
           ts_rank_cd(p.body, q.terms, 32)::REAL, 0, 'transcript_turn'::TEXT
    FROM prompts p CROSS JOIN query q
    WHERE p.body @@ q.terms
), best AS (
    SELECT DISTINCT ON (plan_id) * FROM matches
    ORDER BY plan_id, priority DESC, score DESC, phase_id NULLS LAST,
             agent_session_uuid, turn_id
)
SELECT p.id AS plan_id, p.repo_name AS repo, p.title, p.summary, p.status, p.root_plan_id,
       b.phase_id, ph.title AS phase_title, b.agent_session_uuid, b.turn_id, b.score,
       b.matched_via
FROM best b JOIN catalog p ON p.id = b.plan_id
LEFT JOIN plan_phases ph ON ph.id = b.phase_id
ORDER BY b.priority DESC, b.score DESC, p.updated_at DESC, p.id
LIMIT $6
