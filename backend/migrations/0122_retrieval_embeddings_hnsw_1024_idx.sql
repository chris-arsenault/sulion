-- no-transaction
-- Rebuild the pgvector HNSW ANN index for 1024-dim Titan V2 embeddings.
CREATE INDEX CONCURRENTLY IF NOT EXISTS retrieval_embeddings_embedding_hnsw_1024_idx
    ON retrieval_embeddings USING hnsw (embedding_vector vector_cosine_ops)
    WHERE embedding_dimensions = 1024;
