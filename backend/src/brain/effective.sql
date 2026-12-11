WITH applicable AS (
    SELECT r.*, repo.repo_name AS repository,
           CASE r.authority WHEN 'user' THEN 3 WHEN 'project' THEN 2 WHEN 'observation' THEN 1 ELSE 0 END AS authority_rank
    FROM brain_memories m JOIN brain_revisions r ON (r.memory_id, r.revision) = (m.id, m.head_revision)
    LEFT JOIN repo_runtime_state repo ON repo.repo_id = r.repository_id
    WHERE r.state IN ('active', 'archived')
      AND tstzrange(r.valid_from, r.valid_until) @> NOW()
      AND (r.repository_id IS NULL OR r.repository_id = $1)
      AND (r.collection_id IS NULL OR r.collection_id = $2)
      AND r.applicability <@ $3
), superseded AS (
    SELECT DISTINCT target.memory_id, target.revision
    FROM brain_relations relation
    JOIN applicable source ON (source.memory_id, source.revision) = (relation.memory_id, relation.revision)
    JOIN applicable target ON (target.memory_id, target.revision) = (relation.target_id, relation.target_revision)
    WHERE relation.kind = 'supersedes' AND source.authority_rank >= target.authority_rank
), current AS (
    SELECT a.* FROM applicable a
    LEFT JOIN superseded s ON (s.memory_id, s.revision) = (a.memory_id, a.revision)
    WHERE a.state = 'active' AND s.memory_id IS NULL
), conflicts AS (
    -- A contradiction applies to both parties. A supersession from lower
    -- authority remains visible as an unresolved conflict.
    SELECT relation.memory_id, relation.revision, relation.target_id, relation.target_revision
    FROM brain_relations relation
    JOIN current source ON (source.memory_id, source.revision) = (relation.memory_id, relation.revision)
    JOIN current target ON (target.memory_id, target.revision) = (relation.target_id, relation.target_revision)
    WHERE relation.kind IN ('contradicts', 'supersedes')
), conflicts_both_ways AS (
    SELECT memory_id, revision, target_id, target_revision FROM conflicts
    UNION
    SELECT target_id, target_revision, memory_id, revision FROM conflicts
), term AS (
    SELECT websearch_to_tsquery('simple', $4) AS value
), optional AS (
    SELECT r.*, ts_rank(r.search_document, term.value) AS score
    FROM current r CROSS JOIN term
    WHERE NOT r.mandatory AND (term.value IS NULL OR r.search_document @@ term.value)
    ORDER BY score DESC NULLS LAST, r.recorded_at DESC, r.memory_id
    LIMIT $5
), recalled AS (
    SELECT r.*, NULL::REAL AS score FROM current r WHERE r.mandatory
    UNION ALL
    SELECT * FROM optional
)
SELECT r.*, COALESCE((
    SELECT jsonb_agg(jsonb_build_object('memory_id', c.target_id, 'revision', c.target_revision)
                     ORDER BY c.target_id, c.target_revision)
    FROM conflicts_both_ways c WHERE (c.memory_id, c.revision) = (r.memory_id, r.revision)
), '[]'::JSONB) AS conflicts
FROM recalled r
ORDER BY r.mandatory DESC, r.score DESC NULLS LAST, r.authority_rank DESC, r.recorded_at DESC, r.memory_id;
