WITH RECURSIVE query AS (
    SELECT plainto_tsquery('simple', $1) AS terms
), catalog AS MATERIALIZED (
    SELECT n.id, n.repo_name, n.parent_id, n.id AS root_id, n.title,
           n.body, n.acceptance, n.blocked_reason, n.state,
           n.created_by_agent_session_uuid, n.updated_at,
           ARRAY[n.id] AS path
      FROM visible_plan_nodes($9) n
     WHERE n.parent_id IS NULL
       AND ($2::TEXT IS NULL OR n.repo_name = $2)
    UNION ALL
    SELECT c.id, c.repo_name, c.parent_id, cat.root_id, c.title,
           c.body, c.acceptance, c.blocked_reason, c.state,
           c.created_by_agent_session_uuid, c.updated_at,
           cat.path || c.id
      FROM visible_plan_nodes($9) c
      JOIN catalog cat ON c.parent_id = cat.id
     WHERE NOT (c.id = ANY(cat.path))
), roots AS MATERIALIZED (
    SELECT id FROM catalog WHERE parent_id IS NULL
), links AS MATERIALIZED (
    SELECT s.node_id, s.session_uuid, s.turn_id
      FROM roots r
      CROSS JOIN LATERAL plan_turn_provenance(r.id) s
      JOIN visible_sessions($9) vs ON vs.session_uuid = s.session_uuid
     WHERE $3::UUID IS NULL OR s.session_uuid = $3
     GROUP BY s.node_id, s.session_uuid, s.turn_id
), entry_text AS MATERIALIZED (
    SELECT pe.node_id,
           string_agg(concat_ws(' ', pe.text, pe.rationale), ' ' ORDER BY pe.position, pe.id) AS payload
      FROM plan_entries pe
      JOIN catalog c ON c.id = pe.node_id
     WHERE pe.retired_at IS NULL
     GROUP BY pe.node_id
), documents AS (
    SELECT n.id AS node_id,
           'plan_lexical'::TEXT AS matched_via,
           setweight(to_tsvector('simple', left(n.title, 65536)), 'A') ||
           to_tsvector('simple', left(concat_ws(' ', n.body, n.acceptance, n.blocked_reason, et.payload), 65536)) AS body
      FROM catalog n
      LEFT JOIN entry_text et ON et.node_id = n.id
     WHERE n.state <> 'canceled'
       AND ($3 IS NULL
            OR EXISTS (
                SELECT 1 FROM links l JOIN catalog d ON d.id = l.node_id
                 WHERE n.id = ANY(d.path)
            )
            OR (n.created_by_agent_session_uuid = $3
                AND EXISTS (SELECT 1 FROM visible_sessions($9) vs WHERE vs.session_uuid = $3)))
       AND ($4::TIMESTAMPTZ IS NULL OR n.updated_at >= $4)
       AND ($5::TIMESTAMPTZ IS NULL OR n.updated_at <= $5)
       AND (($7::TEXT IS NULL AND $8::TEXT IS NULL) OR EXISTS (
            SELECT 1 FROM links l
            JOIN catalog d ON d.id = l.node_id
            JOIN timeline_turns tt ON tt.session_uuid = l.session_uuid AND tt.turn_id = l.turn_id
            JOIN claude_sessions s ON s.session_uuid = l.session_uuid
            LEFT JOIN agent_session_metadata asm ON asm.session_uuid = s.session_uuid
            WHERE n.id = ANY(d.path)
              AND ($3 IS NULL OR l.session_uuid = $3)
              AND ($4::TIMESTAMPTZ IS NULL OR tt.end_timestamp >= $4)
              AND ($5::TIMESTAMPTZ IS NULL OR tt.start_timestamp <= $5)
              AND ($7 IS NULL OR s.agent = $7)
              AND ($8 IS NULL OR asm.model = $8)
       ))
), prompts AS (
    SELECT l.node_id, l.session_uuid, l.turn_id,
           to_tsvector('simple', left(t.user_prompt_text, 65536)) AS body
      FROM links l
      JOIN catalog n ON n.id = l.node_id AND n.state <> 'canceled'
      JOIN timeline_turns t USING (session_uuid, turn_id)
      JOIN claude_sessions s ON s.session_uuid = t.session_uuid
      LEFT JOIN agent_session_metadata asm ON asm.session_uuid = t.session_uuid
     WHERE t.user_prompt_text IS NOT NULL
       AND ($4 IS NULL OR t.start_timestamp >= $4)
       AND ($5 IS NULL OR t.start_timestamp <= $5)
       AND ($7 IS NULL OR s.agent = $7)
       AND ($8 IS NULL OR asm.model = $8)
), matches AS (
    SELECT d.node_id, NULL::UUID AS agent_session_uuid, NULL::BIGINT AS turn_id,
           ts_rank_cd(d.body, q.terms, 32)::REAL AS score, 1 AS priority, d.matched_via
      FROM documents d CROSS JOIN query q
     WHERE d.body @@ q.terms
    UNION ALL
    SELECT p.node_id, p.session_uuid, p.turn_id,
           ts_rank_cd(p.body, q.terms, 32)::REAL, 0, 'transcript_turn'::TEXT
      FROM prompts p CROSS JOIN query q
     WHERE p.body @@ q.terms
), best AS (
    SELECT DISTINCT ON (node_id) * FROM matches
     ORDER BY node_id, priority DESC, score DESC, agent_session_uuid, turn_id
)
SELECT n.id AS plan_id, n.repo_name AS repo, n.title, left(n.body, 320) AS summary,
       n.state AS status, n.root_id AS root_plan_id,
       NULL::UUID AS phase_id, NULL::TEXT AS phase_title,
       b.agent_session_uuid, b.turn_id, b.score, b.matched_via
  FROM best b
  JOIN catalog n ON n.id = b.node_id
 ORDER BY b.priority DESC, b.score DESC, n.updated_at DESC, n.id
 LIMIT $6
