WITH scoped AS (
    SELECT r.*, repo.repo_name AS repository,
           CASE r.authority WHEN 'user' THEN 3 WHEN 'project' THEN 2 WHEN 'observation' THEN 1 ELSE 0 END AS authority_rank,
           (r.applicability <@ $3) AS tags_satisfied
    FROM visible_memories($9) m JOIN brain_revisions r ON (r.memory_id, r.revision) = (m.id, m.head_revision)
    LEFT JOIN repo_runtime_state repo ON repo.repo_id = r.repository_id
    WHERE r.state IN ('active', 'archived')
      AND tstzrange(r.valid_from, r.valid_until) @> NOW()
      AND (r.repository_id IS NULL OR r.repository_id = $1)
      AND (r.collection_id IS NULL OR r.collection_id = $2)
), superseded AS (
    -- A scoped exception can only supersede its target when every applicability
    -- condition on the superseding revision is satisfied by the caller's context.
    SELECT DISTINCT target.memory_id, target.revision
    FROM brain_relations relation
    JOIN scoped source ON (source.memory_id, source.revision) = (relation.memory_id, relation.revision)
    JOIN scoped target ON (target.memory_id, target.revision) = (relation.target_id, relation.target_revision)
    WHERE relation.kind = 'supersedes'
      AND source.tags_satisfied
      AND source.authority_rank >= target.authority_rank
), current AS (
    SELECT a.* FROM scoped a
    LEFT JOIN superseded s ON (s.memory_id, s.revision) = (a.memory_id, a.revision)
    WHERE a.state = 'active' AND s.memory_id IS NULL
), conflicts AS (
    -- A contradiction applies to both parties. A supersession from lower
    -- authority remains visible as an unresolved conflict when both sides apply.
    SELECT relation.memory_id, relation.revision, relation.target_id, relation.target_revision
    FROM brain_relations relation
    JOIN current source ON (source.memory_id, source.revision) = (relation.memory_id, relation.revision)
    JOIN current target ON (target.memory_id, target.revision) = (relation.target_id, relation.target_revision)
    WHERE relation.kind IN ('contradicts', 'supersedes')
      AND source.tags_satisfied
      AND target.tags_satisfied
), conflicts_both_ways AS (
    SELECT memory_id, revision, target_id, target_revision FROM conflicts
    UNION
    SELECT target_id, target_revision, memory_id, revision FROM conflicts
), term AS (
    SELECT websearch_to_tsquery('simple', $4) AS value
), optional_docs AS (
    SELECT r.*,
           (r.search_document || to_tsvector('simple', array_to_string(r.applicability, ' '))) AS full_document
    FROM current r
    WHERE NOT r.mandatory
      -- When the caller passes no explicit applicability tags, tagged non-mandatory
      -- memories remain discoverable by query/semantic relevance. When the caller
      -- passes explicit tags, include untagged memories and overlapping tags.
      AND (cardinality($3) = 0
           OR cardinality(r.applicability) = 0
           OR r.applicability && $3)
), scored_optional AS (
    SELECT r.*,
           CASE
             WHEN term.value IS NOT NULL AND r.full_document @@ term.value
               THEN ts_rank(r.full_document, term.value)::REAL
           END AS lex_score,
           CASE
             WHEN $6::vector IS NOT NULL AND e.embedding IS NOT NULL
                  AND (1 - (e.embedding <=> $6::vector)) >= $8
               THEN (1 - (e.embedding <=> $6::vector))::REAL
           END AS sem_score
    FROM optional_docs r
    CROSS JOIN term
    LEFT JOIN brain_embeddings e
      ON (e.memory_id, e.revision, e.model) = (r.memory_id, r.revision, $7)
    WHERE (term.value IS NULL AND $6::vector IS NULL)
       OR (term.value IS NOT NULL AND r.full_document @@ term.value)
       OR ($6::vector IS NOT NULL AND e.embedding IS NOT NULL
           AND (1 - (e.embedding <=> $6::vector)) >= $8)
), optional AS (
    SELECT memory_id, revision, kind, title, body, authority, mandatory, confidence,
           repository_id, collection_id, applicability, state, valid_from, valid_until,
           recorded_at, recorded_by, reflection_job_id, change_reason, search_document,
           repository, authority_rank,
           CASE
             WHEN sem_score IS NOT NULL AND lex_score IS NOT NULL
               THEN (0.7 * sem_score + 0.3 * (lex_score / (1.0 + lex_score)))::REAL
             WHEN sem_score IS NOT NULL THEN sem_score
             ELSE lex_score
           END AS score
    FROM scored_optional
    ORDER BY score DESC NULLS LAST, authority_rank DESC, recorded_at DESC, memory_id
    LIMIT $5
), recalled AS (
    -- Mandatory guidance fires automatically only when its applicability
    -- preconditions are satisfied by the caller's context.
    SELECT memory_id, revision, kind, title, body, authority, mandatory, confidence,
           repository_id, collection_id, applicability, state, valid_from, valid_until,
           recorded_at, recorded_by, reflection_job_id, change_reason, search_document,
           repository, authority_rank, NULL::REAL AS score
    FROM current WHERE mandatory AND tags_satisfied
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
