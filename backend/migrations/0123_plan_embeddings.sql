-- Semantic embeddings for plans (phase_id IS NULL) and non-retired phases
-- (phase_id IS NOT NULL). Uses real foreign keys so deleted plans/phases clean
-- up automatically; retired phases are pruned by the plan indexer.

CREATE TABLE plan_embeddings (
    id BIGSERIAL PRIMARY KEY,
    plan_id UUID NOT NULL REFERENCES plans(id) ON DELETE CASCADE,
    phase_id UUID REFERENCES plan_phases(id) ON DELETE CASCADE,
    content_hash TEXT NOT NULL,
    embedding_model TEXT NOT NULL,
    embedding_vector vector(1024) NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE UNIQUE INDEX plan_embeddings_plan_uidx
    ON plan_embeddings (plan_id)
    WHERE phase_id IS NULL;

CREATE UNIQUE INDEX plan_embeddings_plan_phase_uidx
    ON plan_embeddings (plan_id, phase_id)
    WHERE phase_id IS NOT NULL;

CREATE INDEX plan_embeddings_model_idx
    ON plan_embeddings (embedding_model);
