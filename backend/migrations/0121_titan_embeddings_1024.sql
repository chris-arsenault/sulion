-- Cut over all pgvector embedding columns in place from 768-dim Nomic to
-- 1024-dim Amazon Titan Text Embeddings V2.
--
-- Truncating the derived embedding tables and clearing session_topics vectors
-- lets the column type alterations run instantaneously; the retrieval service
-- bootstrap and background indexers rebuild all vectors under the new model.

DROP INDEX IF EXISTS retrieval_embeddings_embedding_hnsw_768_idx;

TRUNCATE retrieval_embeddings,
         retrieval_embedding_sources,
         retrieval_embedding_backfills,
         brain_embeddings;

UPDATE session_topics
   SET embedding = NULL,
       embedding_model = NULL
 WHERE embedding IS NOT NULL
    OR embedding_model IS NOT NULL;

ALTER TABLE retrieval_embeddings
    ALTER COLUMN embedding_vector TYPE vector(1024)
    USING NULL::vector(1024);

ALTER TABLE session_topics
    ALTER COLUMN embedding TYPE vector(1024)
    USING NULL::vector(1024);

ALTER TABLE brain_embeddings
    ALTER COLUMN embedding TYPE vector(1024)
    USING NULL::vector(1024);

-- Seed running backfill runs atomically in the same transaction as TRUNCATE so
-- a live ingester writing new rows before sulion-retrieval restarts cannot
-- prevent automatic full reindexing across every tenant with existing sessions.
WITH gen AS (
    SELECT nextval('retrieval_embedding_backfill_generation_seq')::BIGINT AS id
)
INSERT INTO retrieval_embedding_backfills
    (generation, source_family, force, owner_id, status, updated_at)
SELECT gen.id, f.source_family, FALSE, t.root_id, 'running', NOW()
  FROM gen
  CROSS JOIN tenants t
  CROSS JOIN (VALUES ('event_block'), ('operation_result'), ('turn_digest')) AS f(source_family)
 WHERE EXISTS (
     SELECT 1
       FROM claude_sessions cs
       JOIN session_owners so ON so.id = cs.owner_id
      WHERE so.tenant_id = t.id
 );
