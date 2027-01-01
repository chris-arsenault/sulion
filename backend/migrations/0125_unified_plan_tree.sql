-- Unified relational Plan Tree replacing fragmented plans, plan_phases,
-- plan_branch_anchors, authoring JSONB, and project_vision_revisions.
-- See ADR 0046.

-- Acquire exclusive locks upfront on every table altered, updated, or dropped
-- below so concurrent readers from an older rolling-update pod cannot trigger
-- a mid-transaction lock-upgrade deadlock.
LOCK TABLE
    pty_sessions,
    claude_sessions,
    session_owners,
    workspaces,
    plans,
    plan_phases,
    plan_branch_anchors,
    plan_attachments,
    plan_events,
    plan_embeddings,
    project_vision_revisions,
    brain_reviewed_plan_events,
    brain_evidence,
    brain_episode_evidence,
    brain_inquiry_evidence
IN ACCESS EXCLUSIVE MODE;

-- ============================================================================
-- 1. Core Plan Tree tables
-- ============================================================================

CREATE TABLE plan_nodes (
    id UUID PRIMARY KEY,
    repo_name TEXT NOT NULL,
    parent_id UUID REFERENCES plan_nodes(id) ON DELETE RESTRICT,
    position INTEGER NOT NULL CHECK (position > 0),
    title TEXT NOT NULL,
    body TEXT NOT NULL DEFAULT '',
    acceptance TEXT NOT NULL DEFAULT '',
    size TEXT CHECK (size IS NULL OR size IN ('s', 'm', 'l')),
    state TEXT NOT NULL DEFAULT 'draft'
        CHECK (state IN ('draft', 'ready', 'in_progress', 'blocked', 'done', 'canceled')),
    blocked_reason TEXT,
    assigned_role TEXT,
    superseded_by UUID REFERENCES plan_nodes(id) ON DELETE SET NULL,
    revision BIGINT NOT NULL DEFAULT 1,
    owner_id UUID NOT NULL DEFAULT tenant_root('personal') REFERENCES session_owners(id),
    created_by_pty_id UUID REFERENCES pty_sessions(id) ON DELETE SET NULL,
    created_by_agent_session_uuid UUID REFERENCES claude_sessions(session_uuid) ON DELETE SET NULL,
    started_at TIMESTAMPTZ,
    completed_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    CHECK (parent_id IS NULL OR parent_id <> id)
);

CREATE INDEX plan_nodes_repo_parent_pos_idx
    ON plan_nodes(repo_name, parent_id, position);

CREATE INDEX plan_nodes_parent_pos_idx
    ON plan_nodes(parent_id, position)
    WHERE parent_id IS NOT NULL;

CREATE INDEX plan_nodes_repo_root_pos_idx
    ON plan_nodes(repo_name, position)
    WHERE parent_id IS NULL;

CREATE INDEX plan_nodes_repo_open_state_idx
    ON plan_nodes(repo_name, state)
    WHERE state NOT IN ('done', 'canceled');

CREATE INDEX plan_nodes_repo_updated_idx
    ON plan_nodes(repo_name, updated_at DESC);

CREATE TABLE plan_dependencies (
    node_id UUID NOT NULL REFERENCES plan_nodes(id) ON DELETE CASCADE,
    depends_on_id UUID NOT NULL REFERENCES plan_nodes(id) ON DELETE CASCADE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (node_id, depends_on_id),
    CHECK (node_id <> depends_on_id)
);

CREATE INDEX plan_dependencies_depends_on_idx
    ON plan_dependencies(depends_on_id);

CREATE TABLE plan_entries (
    id UUID PRIMARY KEY,
    node_id UUID NOT NULL REFERENCES plan_nodes(id) ON DELETE CASCADE,
    position INTEGER NOT NULL CHECK (position > 0),
    kind TEXT NOT NULL
        CHECK (kind IN ('requirement', 'boundary', 'decision', 'question', 'assumption')),
    text TEXT NOT NULL,
    rationale TEXT,
    source TEXT,
    attribution TEXT
        CHECK (attribution IS NULL OR attribution IN ('user_requirement', 'user_correction', 'agent_proposal')),
    provisional BOOLEAN NOT NULL DEFAULT FALSE,
    blocking BOOLEAN NOT NULL DEFAULT TRUE,
    answer_entry_id UUID REFERENCES plan_entries(id) ON DELETE SET NULL,
    revision BIGINT NOT NULL DEFAULT 1,
    retired_at TIMESTAMPTZ,
    superseded_by UUID REFERENCES plan_entries(id) ON DELETE SET NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX plan_entries_node_pos_idx
    ON plan_entries(node_id, position);

CREATE INDEX plan_entries_node_active_kind_idx
    ON plan_entries(node_id, kind)
    WHERE retired_at IS NULL;

CREATE TABLE plan_node_basis (
    node_id UUID NOT NULL REFERENCES plan_nodes(id) ON DELETE CASCADE,
    entry_id UUID NOT NULL REFERENCES plan_entries(id) ON DELETE CASCADE,
    entry_revision BIGINT NOT NULL DEFAULT 1,
    PRIMARY KEY (node_id, entry_id)
);

CREATE INDEX plan_node_basis_entry_idx
    ON plan_node_basis(entry_id);

CREATE TABLE plan_evidence (
    id UUID PRIMARY KEY,
    node_id UUID NOT NULL REFERENCES plan_nodes(id) ON DELETE CASCADE,
    observation TEXT NOT NULL,
    reference TEXT,
    node_revision BIGINT NOT NULL,
    ancestor_revisions JSONB NOT NULL DEFAULT '{}'::jsonb,
    actor_kind TEXT NOT NULL DEFAULT 'agent'
        CHECK (actor_kind IN ('agent', 'user', 'system')),
    pty_session_id UUID REFERENCES pty_sessions(id) ON DELETE SET NULL,
    agent_session_uuid UUID REFERENCES claude_sessions(session_uuid) ON DELETE SET NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX plan_evidence_node_created_idx
    ON plan_evidence(node_id, created_at DESC);

CREATE TABLE plan_node_diagrams (
    node_id UUID NOT NULL REFERENCES plan_nodes(id) ON DELETE CASCADE,
    workspace_id UUID NOT NULL,
    object_id TEXT NOT NULL DEFAULT '',
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (node_id, workspace_id, object_id)
);

ALTER TABLE workspaces
    ADD COLUMN plan_node_id UUID REFERENCES plan_nodes(id) ON DELETE SET NULL;

CREATE INDEX workspaces_plan_node_idx
    ON workspaces(plan_node_id)
    WHERE plan_node_id IS NOT NULL AND state <> 'deleted';

-- ============================================================================
-- 2. One-time data migration from legacy tables into Plan Tree
-- ============================================================================

-- Safe parsing helpers scoped to this migration session so malformed or empty
-- JSONB values never abort under Postgres query-planner predicate reordering.
CREATE FUNCTION pg_temp.try_uuid(val text) RETURNS uuid LANGUAGE sql IMMUTABLE AS $$
    SELECT CASE
        WHEN val IS NOT NULL
         AND val ~ '^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$'
        THEN val::uuid
        ELSE NULL
    END
$$;

CREATE FUNCTION pg_temp.try_bigint(val text) RETURNS bigint LANGUAGE sql IMMUTABLE AS $$
    SELECT CASE
        WHEN val IS NOT NULL AND val ~ '^-?[0-9]{1,18}$'
        THEN val::bigint
        ELSE NULL
    END
$$;

-- 2a. Migrate plans and plan_phases depth-by-depth so parent_id FKs are always
--     satisfied (root plan -> its phases -> depth-1 branch plans anchored to
--     those phases -> depth-1 phases -> ...).
DO $$
DECLARE
    d INTEGER;
BEGIN
    FOR d IN SELECT DISTINCT depth FROM plans ORDER BY depth ASC LOOP
        -- Insert plans at depth d
        WITH plan_targets AS (
            SELECT
                p.id,
                p.repo_name,
                CASE
                    WHEN p.parent_plan_id IS NULL THEN NULL
                    ELSE COALESCE(
                        (
                            SELECT a.parent_phase_id
                            FROM plan_branch_anchors a
                            JOIN plan_phases ph
                              ON ph.id = a.parent_phase_id
                             AND ph.plan_id = p.parent_plan_id
                            JOIN plan_nodes existing_anchor
                              ON existing_anchor.id = a.parent_phase_id
                            WHERE a.plan_id = p.id
                            ORDER BY ph.position ASC, a.created_at ASC, a.parent_phase_id ASC
                            LIMIT 1
                        ),
                        p.parent_plan_id
                    )
                END AS target_parent_id,
                p.title,
                COALESCE(
                    array_to_string(
                        array_remove(ARRAY[
                            NULLIF(BTRIM(p.summary), ''),
                            CASE
                                WHEN NULLIF(BTRIM(p.outcome), '') IS NOT NULL
                                THEN '## Outcome' || E'\n\n' || BTRIM(p.outcome)
                            END,
                            CASE
                                WHEN p.authoring IS NOT NULL
                                 AND NULLIF(BTRIM(p.authoring->>'technical_details'), '') IS NOT NULL
                                THEN '## Technical Details' || E'\n\n' || BTRIM(p.authoring->>'technical_details')
                            END
                        ], NULL),
                        E'\n\n'
                    ),
                    ''
                ) AS body,
                CASE p.status
                    WHEN 'active' THEN 'in_progress'
                    WHEN 'paused' THEN 'draft'
                    WHEN 'completed' THEN 'done'
                    WHEN 'canceled' THEN 'canceled'
                    ELSE 'draft'
                END AS state,
                GREATEST(p.revision, p.authoring_revision, 1) AS revision,
                COALESCE(
                    (SELECT o.id FROM session_owners o WHERE o.id = p.created_by_pty_id),
                    tenant_root('personal')
                ) AS owner_id,
                p.created_by_pty_id,
                p.created_by_agent_session_uuid,
                CASE WHEN p.status IN ('active', 'completed') THEN p.created_at ELSE NULL END AS started_at,
                p.closed_at AS completed_at,
                p.created_at,
                p.updated_at
            FROM plans p
            WHERE p.depth = d
        ),
        existing_max AS (
            SELECT
                repo_name,
                parent_id,
                COALESCE(MAX(position), 0) AS max_pos
            FROM plan_nodes
            GROUP BY repo_name, parent_id
        )
        INSERT INTO plan_nodes (
            id, repo_name, parent_id, position, title, body, acceptance,
            size, state, blocked_reason, assigned_role, superseded_by,
            revision, owner_id, created_by_pty_id, created_by_agent_session_uuid,
            started_at, completed_at, created_at, updated_at
        )
        SELECT
            pt.id,
            pt.repo_name,
            pt.target_parent_id,
            COALESCE(em.max_pos, 0)
                + ROW_NUMBER() OVER (
                    PARTITION BY pt.repo_name, pt.target_parent_id
                    ORDER BY pt.created_at ASC, pt.id ASC
                )::INTEGER,
            pt.title,
            pt.body,
            '',
            NULL,
            pt.state,
            NULL,
            NULL,
            NULL,
            pt.revision,
            pt.owner_id,
            pt.created_by_pty_id,
            pt.created_by_agent_session_uuid,
            pt.started_at,
            pt.completed_at,
            pt.created_at,
            pt.updated_at
        FROM plan_targets pt
        LEFT JOIN existing_max em
          ON em.repo_name = pt.repo_name
         AND em.parent_id IS NOT DISTINCT FROM pt.target_parent_id;

        -- Insert phases belonging to plans at depth d
        INSERT INTO plan_nodes (
            id, repo_name, parent_id, position, title, body, acceptance,
            size, state, blocked_reason, assigned_role, superseded_by,
            revision, owner_id, created_by_pty_id, created_by_agent_session_uuid,
            started_at, completed_at, created_at, updated_at
        )
        SELECT
            ph.id,
            p.repo_name,
            ph.plan_id,
            ph.position,
            ph.title,
            COALESCE(
                array_to_string(
                    array_remove(ARRAY[
                        NULLIF(BTRIM(ph.description), ''),
                        CASE
                            WHEN p.authoring IS NOT NULL
                             AND jsonb_typeof(p.authoring->'phases') = 'object'
                             AND NULLIF(BTRIM(p.authoring->'phases'->(ph.id::text)->>'implementation'), '') IS NOT NULL
                            THEN '## Implementation' || E'\n\n' || BTRIM(p.authoring->'phases'->(ph.id::text)->>'implementation')
                        END
                    ], NULL),
                    E'\n\n'
                ),
                ''
            ),
            CASE
                WHEN p.authoring IS NOT NULL
                 AND jsonb_typeof(p.authoring->'phases') = 'object'
                THEN COALESCE(BTRIM(p.authoring->'phases'->(ph.id::text)->>'acceptance'), '')
                ELSE ''
            END,
            ph.size,
            CASE
                WHEN ph.retired_at IS NOT NULL THEN 'canceled'
                WHEN ph.status = 'pending' AND p.status = 'paused' THEN 'draft'
                WHEN ph.status = 'pending' THEN 'ready'
                WHEN ph.status = 'in_progress' THEN 'in_progress'
                WHEN ph.status = 'blocked' THEN 'blocked'
                WHEN ph.status = 'completed' THEN 'done'
                WHEN ph.status = 'skipped' THEN 'canceled'
                ELSE 'draft'
            END,
            CASE WHEN ph.status = 'blocked' THEN ph.status_note ELSE NULL END,
            ph.assigned_role,
            NULL,
            1,
            pn.owner_id,
            p.created_by_pty_id,
            p.created_by_agent_session_uuid,
            ph.started_at,
            ph.completed_at,
            ph.created_at,
            ph.updated_at
        FROM plan_phases ph
        JOIN plans p ON p.id = ph.plan_id
        JOIN plan_nodes pn ON pn.id = p.id
        WHERE p.depth = d;
    END LOOP;
END $$;

-- Preserve retired phase successor linkage where present
UPDATE plan_nodes n
   SET superseded_by = pg_temp.try_uuid(p.authoring->'phases'->(n.id::text)->'successors'->>0)
  FROM plan_phases ph
  JOIN plans p ON p.id = ph.plan_id
 WHERE n.id = ph.id
   AND p.authoring IS NOT NULL
   AND jsonb_typeof(p.authoring->'phases') = 'object'
   AND jsonb_typeof(p.authoring->'phases'->(n.id::text)->'successors') = 'array'
   AND pg_temp.try_uuid(p.authoring->'phases'->(n.id::text)->'successors'->>0) IS NOT NULL
   AND pg_temp.try_uuid(p.authoring->'phases'->(n.id::text)->'successors'->>0) <> n.id
   AND EXISTS (
       SELECT 1 FROM plan_nodes target
       WHERE target.id = pg_temp.try_uuid(p.authoring->'phases'->(n.id::text)->'successors'->>0)
   );

-- 2b. Migrate latest project_vision_revisions per (owner_id, repo) as root nodes
WITH vision_bounds AS (
    SELECT owner_id, repo, MIN(created_at) AS first_created_at
    FROM project_vision_revisions
    GROUP BY owner_id, repo
),
latest_vision AS (
    SELECT DISTINCT ON (v.owner_id, v.repo)
        v.owner_id,
        v.repo,
        v.revision,
        v.body,
        vb.first_created_at AS created_at,
        v.created_at AS updated_at
    FROM project_vision_revisions v
    JOIN vision_bounds vb ON vb.owner_id = v.owner_id AND vb.repo = v.repo
    ORDER BY v.owner_id, v.repo, v.revision DESC
),
repo_max_root AS (
    SELECT repo_name, COALESCE(MAX(position), 0) AS max_pos
    FROM plan_nodes
    WHERE parent_id IS NULL
    GROUP BY repo_name
)
INSERT INTO plan_nodes (
    id, repo_name, parent_id, position, title, body, acceptance,
    state, revision, owner_id, created_at, updated_at
)
SELECT
    gen_random_uuid(),
    lv.repo,
    NULL,
    COALESCE(m.max_pos, 0)
        + ROW_NUMBER() OVER (PARTITION BY lv.repo ORDER BY lv.created_at ASC, lv.owner_id ASC)::INTEGER,
    'Product Vision',
    lv.body,
    '',
    'draft',
    lv.revision,
    lv.owner_id,
    lv.created_at,
    lv.updated_at
FROM latest_vision lv
LEFT JOIN repo_max_root m ON m.repo_name = lv.repo;

-- 2c. Migrate authored entries (authoring IS NOT NULL) into plan_entries
INSERT INTO plan_entries (
    id, node_id, position, kind, text, rationale, source,
    attribution, provisional, blocking, answer_entry_id,
    revision, retired_at, superseded_by, created_at, updated_at
)
SELECT
    pg_temp.try_uuid(e.item->>'id') AS id,
    p.id AS node_id,
    e.ord::INTEGER AS position,
    CASE e.item->>'kind'
        WHEN 'requirement' THEN 'requirement'
        WHEN 'boundary' THEN 'boundary'
        WHEN 'principle' THEN 'boundary'
        WHEN 'assumption' THEN 'assumption'
        WHEN 'decision' THEN 'decision'
        WHEN 'question' THEN 'question'
        WHEN 'hypothesis' THEN 'assumption'
        WHEN 'example' THEN 'requirement'
        ELSE 'requirement'
    END AS kind,
    COALESCE(e.item->>'text', '') AS text,
    NULLIF(
        array_to_string(
            array_remove(ARRAY[
                NULLIF(BTRIM(e.item->>'rationale'), ''),
                CASE
                    WHEN e.item->>'kind' = 'hypothesis'
                     AND NULLIF(BTRIM(e.item->>'test'), '') IS NOT NULL
                    THEN 'Test: ' || BTRIM(e.item->>'test')
                END,
                CASE
                    WHEN e.item->>'kind' = 'hypothesis'
                     AND NULLIF(BTRIM(e.item->>'result'), '') IS NOT NULL
                    THEN 'Result: ' || BTRIM(e.item->>'result')
                END,
                CASE
                    WHEN e.item->>'kind' = 'hypothesis'
                     AND NULLIF(BTRIM(e.item->>'evidence'), '') IS NOT NULL
                    THEN 'Evidence: ' || BTRIM(e.item->>'evidence')
                END,
                CASE
                    WHEN e.item->>'kind' = 'example'
                     AND NULLIF(BTRIM(e.item->>'generalization'), '') IS NOT NULL
                    THEN 'Generalization: ' || BTRIM(e.item->>'generalization')
                END
            ], NULL),
            E'\n'
        ),
        ''
    ) AS rationale,
    NULLIF(e.item->>'source', '') AS source,
    CASE
        WHEN e.item->>'kind' = 'boundary' THEN
            CASE
                WHEN e.item->>'attribution' IN ('user_requirement', 'user_correction', 'agent_proposal')
                THEN e.item->>'attribution'
                ELSE 'user_requirement'
            END
        WHEN e.item->>'kind' = 'principle' THEN
            CASE
                WHEN e.item->>'attribution' IN ('user_requirement', 'user_correction', 'agent_proposal')
                THEN e.item->>'attribution'
                ELSE 'user_requirement'
            END
        ELSE NULL
    END AS attribution,
    CASE
        WHEN e.item->>'kind' = 'decision' AND e.item->'provisional' = 'true'::jsonb
        THEN TRUE
        ELSE FALSE
    END AS provisional,
    TRUE AS blocking,
    NULL AS answer_entry_id,
    1 AS revision,
    CASE
        WHEN e.item->'retired' = 'true'::jsonb
        THEN p.updated_at
        ELSE NULL
    END AS retired_at,
    NULL AS superseded_by,
    p.created_at,
    p.updated_at
FROM plans p
CROSS JOIN LATERAL jsonb_array_elements(
    CASE
        WHEN p.authoring IS NOT NULL AND jsonb_typeof(p.authoring->'entries') = 'array'
        THEN p.authoring->'entries'
        ELSE '[]'::jsonb
    END
) WITH ORDINALITY AS e(item, ord)
WHERE pg_temp.try_uuid(e.item->>'id') IS NOT NULL
ON CONFLICT (id) DO NOTHING;

-- Second pass: link question answers and entry successors now that all entries exist
UPDATE plan_entries pe
   SET answer_entry_id = CASE
           WHEN pg_temp.try_uuid(e.item->>'answer') IS NOT NULL
            AND pg_temp.try_uuid(e.item->>'answer') <> pe.id
            AND EXISTS (SELECT 1 FROM plan_entries ans WHERE ans.id = pg_temp.try_uuid(e.item->>'answer'))
           THEN pg_temp.try_uuid(e.item->>'answer')
           ELSE NULL
       END,
       superseded_by = CASE
           WHEN jsonb_typeof(e.item->'successors') = 'array'
            AND pg_temp.try_uuid(e.item->'successors'->>0) IS NOT NULL
            AND pg_temp.try_uuid(e.item->'successors'->>0) <> pe.id
            AND EXISTS (SELECT 1 FROM plan_entries suc WHERE suc.id = pg_temp.try_uuid(e.item->'successors'->>0))
           THEN pg_temp.try_uuid(e.item->'successors'->>0)
           ELSE NULL
       END
  FROM plans p
  CROSS JOIN LATERAL jsonb_array_elements(
      CASE
          WHEN p.authoring IS NOT NULL AND jsonb_typeof(p.authoring->'entries') = 'array'
          THEN p.authoring->'entries'
          ELSE '[]'::jsonb
      END
  ) AS e(item)
 WHERE pe.id = pg_temp.try_uuid(e.item->>'id')
   AND pe.node_id = p.id
   AND (
       pg_temp.try_uuid(e.item->>'answer') IS NOT NULL
       OR (jsonb_typeof(e.item->'successors') = 'array' AND jsonb_array_length(e.item->'successors') > 0)
   );

-- 2d. Migrate legacy PlanGuidance columns (authoring IS NULL) into plan_entries
WITH legacy_entries AS (
    SELECT
        p.id AS node_id,
        1 AS grp,
        b.ord,
        'boundary'::TEXT AS kind,
        COALESCE(b.item->>'text', '') AS text,
        CASE
            WHEN b.item->>'source' IN ('user_requirement', 'user_correction', 'agent_proposal')
            THEN b.item->>'source'
            ELSE 'user_requirement'
        END AS attribution,
        p.created_at,
        p.updated_at
    FROM plans p
    CROSS JOIN LATERAL jsonb_array_elements(
        CASE WHEN jsonb_typeof(p.boundaries) = 'array' THEN p.boundaries ELSE '[]'::jsonb END
    ) WITH ORDINALITY AS b(item, ord)
    WHERE p.authoring IS NULL
      AND NULLIF(BTRIM(b.item->>'text'), '') IS NOT NULL

    UNION ALL

    SELECT
        p.id AS node_id,
        2 AS grp,
        pr.ord,
        'boundary'::TEXT AS kind,
        pr.val AS text,
        'user_requirement'::TEXT AS attribution,
        p.created_at,
        p.updated_at
    FROM plans p
    CROSS JOIN LATERAL unnest(p.principles) WITH ORDINALITY AS pr(val, ord)
    WHERE p.authoring IS NULL
      AND NULLIF(BTRIM(pr.val), '') IS NOT NULL

    UNION ALL

    SELECT
        p.id AS node_id,
        3 AS grp,
        a.ord,
        'assumption'::TEXT AS kind,
        a.val AS text,
        NULL::TEXT AS attribution,
        p.created_at,
        p.updated_at
    FROM plans p
    CROSS JOIN LATERAL unnest(p.assumptions) WITH ORDINALITY AS a(val, ord)
    WHERE p.authoring IS NULL
      AND NULLIF(BTRIM(a.val), '') IS NOT NULL
)
INSERT INTO plan_entries (
    id, node_id, position, kind, text, attribution,
    provisional, blocking, revision, created_at, updated_at
)
SELECT
    gen_random_uuid(),
    le.node_id,
    ROW_NUMBER() OVER (PARTITION BY le.node_id ORDER BY le.grp ASC, le.ord ASC)::INTEGER,
    le.kind,
    le.text,
    le.attribution,
    FALSE,
    TRUE,
    1,
    le.created_at,
    le.updated_at
FROM legacy_entries le;

-- 2e. Migrate phase depends_on -> plan_dependencies
INSERT INTO plan_dependencies (node_id, depends_on_id, created_at)
SELECT DISTINCT
    pg_temp.try_uuid(ph.key) AS node_id,
    pg_temp.try_uuid(dep.val) AS depends_on_id,
    p.updated_at
FROM plans p
CROSS JOIN LATERAL jsonb_each(
    CASE
        WHEN p.authoring IS NOT NULL AND jsonb_typeof(p.authoring->'phases') = 'object'
        THEN p.authoring->'phases'
        ELSE '{}'::jsonb
    END
) AS ph(key, detail)
CROSS JOIN LATERAL jsonb_array_elements_text(
    CASE
        WHEN jsonb_typeof(ph.detail->'depends_on') = 'array'
        THEN ph.detail->'depends_on'
        ELSE '[]'::jsonb
    END
) AS dep(val)
JOIN plan_nodes src ON src.id = pg_temp.try_uuid(ph.key)
JOIN plan_nodes dst ON dst.id = pg_temp.try_uuid(dep.val)
WHERE pg_temp.try_uuid(ph.key) <> pg_temp.try_uuid(dep.val)
ON CONFLICT (node_id, depends_on_id) DO NOTHING;

-- 2f. Migrate phase basis -> plan_node_basis
INSERT INTO plan_node_basis (node_id, entry_id, entry_revision)
SELECT DISTINCT
    pg_temp.try_uuid(ph.key) AS node_id,
    pg_temp.try_uuid(b.val) AS entry_id,
    1::BIGINT
FROM plans p
CROSS JOIN LATERAL jsonb_each(
    CASE
        WHEN p.authoring IS NOT NULL AND jsonb_typeof(p.authoring->'phases') = 'object'
        THEN p.authoring->'phases'
        ELSE '{}'::jsonb
    END
) AS ph(key, detail)
CROSS JOIN LATERAL jsonb_array_elements_text(
    CASE
        WHEN jsonb_typeof(ph.detail->'basis') = 'array'
        THEN ph.detail->'basis'
        ELSE '[]'::jsonb
    END
) AS b(val)
JOIN plan_nodes n ON n.id = pg_temp.try_uuid(ph.key)
JOIN plan_entries pe ON pe.id = pg_temp.try_uuid(b.val)
ON CONFLICT (node_id, entry_id) DO NOTHING;

-- 2g. Migrate phase evidence -> plan_evidence
INSERT INTO plan_evidence (
    id, node_id, observation, reference, node_revision, ancestor_revisions,
    actor_kind, pty_session_id, agent_session_uuid, created_at
)
SELECT
    gen_random_uuid(),
    pg_temp.try_uuid(ph.key),
    COALESCE(ev.item->>'observation', ''),
    NULLIF(ev.item->>'reference', ''),
    COALESCE(pg_temp.try_bigint(ev.item->>'revision'), 1),
    CASE
        WHEN jsonb_typeof(ev.item->'ancestors') = 'object' THEN ev.item->'ancestors'
        ELSE '{}'::jsonb
    END,
    'agent',
    NULL,
    NULL,
    p.updated_at
FROM plans p
CROSS JOIN LATERAL jsonb_each(
    CASE
        WHEN p.authoring IS NOT NULL AND jsonb_typeof(p.authoring->'phases') = 'object'
        THEN p.authoring->'phases'
        ELSE '{}'::jsonb
    END
) AS ph(key, detail)
CROSS JOIN LATERAL jsonb_array_elements(
    CASE
        WHEN jsonb_typeof(ph.detail->'evidence') = 'array'
        THEN ph.detail->'evidence'
        ELSE '[]'::jsonb
    END
) AS ev(item)
JOIN plan_nodes n ON n.id = pg_temp.try_uuid(ph.key);

-- 2h. Migrate authoring->'diagrams' -> plan_node_diagrams
-- Whole-diagram attachment to the owning plan node:
INSERT INTO plan_node_diagrams (node_id, workspace_id, object_id, created_at)
SELECT DISTINCT
    p.id,
    pg_temp.try_uuid(dg.key),
    '',
    p.updated_at
FROM plans p
CROSS JOIN LATERAL jsonb_each(
    CASE
        WHEN p.authoring IS NOT NULL AND jsonb_typeof(p.authoring->'diagrams') = 'object'
        THEN p.authoring->'diagrams'
        ELSE '{}'::jsonb
    END
) AS dg(key, links)
JOIN repo_arconis_diagrams rad
  ON rad.repo_name = p.repo_name
 AND rad.workspace_id = pg_temp.try_uuid(dg.key)
ON CONFLICT (node_id, workspace_id, object_id) DO NOTHING;

-- Specific canvas object links on phase nodes:
INSERT INTO plan_node_diagrams (node_id, workspace_id, object_id, created_at)
SELECT DISTINCT
    pg_temp.try_uuid(lnk.item->>'phase_id'),
    pg_temp.try_uuid(dg.key),
    COALESCE(lnk.item->>'object_id', ''),
    p.updated_at
FROM plans p
CROSS JOIN LATERAL jsonb_each(
    CASE
        WHEN p.authoring IS NOT NULL AND jsonb_typeof(p.authoring->'diagrams') = 'object'
        THEN p.authoring->'diagrams'
        ELSE '{}'::jsonb
    END
) AS dg(key, links)
JOIN repo_arconis_diagrams rad
  ON rad.repo_name = p.repo_name
 AND rad.workspace_id = pg_temp.try_uuid(dg.key)
CROSS JOIN LATERAL jsonb_array_elements(
    CASE WHEN jsonb_typeof(dg.links) = 'array' THEN dg.links ELSE '[]'::jsonb END
) AS lnk(item)
JOIN plan_nodes n ON n.id = pg_temp.try_uuid(lnk.item->>'phase_id')
ON CONFLICT (node_id, workspace_id, object_id) DO NOTHING;

-- ============================================================================
-- 3. Rebuild plan_attachments, plan_events, plan_embeddings on node_id
-- ============================================================================

CREATE TABLE plan_attachments_v2 (
    id UUID PRIMARY KEY,
    node_id UUID NOT NULL REFERENCES plan_nodes(id) ON DELETE CASCADE,
    pty_session_id UUID NOT NULL REFERENCES pty_sessions(id) ON DELETE CASCADE,
    agent_session_uuid UUID REFERENCES claude_sessions(session_uuid) ON DELETE SET NULL,
    workspace_id UUID REFERENCES workspaces(id) ON DELETE SET NULL,
    claimed BOOLEAN NOT NULL DEFAULT FALSE,
    attached_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    detached_at TIMESTAMPTZ
);

WITH ranked_attachments AS (
    SELECT
        a.id,
        COALESCE(a.phase_id, a.plan_id) AS node_id,
        a.pty_session_id,
        a.agent_session_uuid,
        pty.workspace_id,
        a.phase_id IS NOT NULL AS had_phase,
        a.attached_at,
        a.detached_at,
        ROW_NUMBER() OVER (
            PARTITION BY COALESCE(a.phase_id, a.plan_id), (a.detached_at IS NULL), (a.phase_id IS NOT NULL)
            ORDER BY a.attached_at DESC, a.id DESC
        ) AS active_claim_rank
    FROM plan_attachments a
    JOIN plan_nodes n ON n.id = COALESCE(a.phase_id, a.plan_id)
    LEFT JOIN pty_sessions pty ON pty.id = a.pty_session_id
)
INSERT INTO plan_attachments_v2 (
    id, node_id, pty_session_id, agent_session_uuid, workspace_id,
    claimed, attached_at, detached_at
)
SELECT
    id,
    node_id,
    pty_session_id,
    agent_session_uuid,
    workspace_id,
    CASE
        WHEN NOT had_phase THEN FALSE
        WHEN detached_at IS NOT NULL THEN TRUE
        ELSE active_claim_rank = 1
    END AS claimed,
    attached_at,
    detached_at
FROM ranked_attachments;

CREATE TABLE plan_events_v2 (
    id BIGSERIAL PRIMARY KEY,
    node_id UUID NOT NULL REFERENCES plan_nodes(id) ON DELETE CASCADE,
    event_type TEXT NOT NULL,
    actor_kind TEXT NOT NULL CHECK (actor_kind IN ('agent', 'user', 'system')),
    pty_session_id UUID REFERENCES pty_sessions(id) ON DELETE SET NULL,
    agent_session_uuid UUID REFERENCES claude_sessions(session_uuid) ON DELETE SET NULL,
    from_state TEXT,
    to_state TEXT,
    note TEXT,
    from_title TEXT,
    to_title TEXT,
    node_revision BIGINT,
    change_detail JSONB,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

INSERT INTO plan_events_v2 (
    id, node_id, event_type, actor_kind, pty_session_id, agent_session_uuid,
    from_state, to_state, note, from_title, to_title, node_revision, change_detail, created_at
)
SELECT
    e.id,
    COALESCE(e.phase_id, e.plan_id) AS node_id,
    e.event_type,
    e.actor_kind,
    e.pty_session_id,
    e.agent_session_uuid,
    CASE e.from_status
        WHEN 'active' THEN 'in_progress'
        WHEN 'paused' THEN 'draft'
        WHEN 'pending' THEN 'ready'
        WHEN 'in_progress' THEN 'in_progress'
        WHEN 'blocked' THEN 'blocked'
        WHEN 'completed' THEN 'done'
        WHEN 'skipped' THEN 'canceled'
        WHEN 'canceled' THEN 'canceled'
        ELSE e.from_status
    END,
    CASE e.to_status
        WHEN 'active' THEN 'in_progress'
        WHEN 'paused' THEN 'draft'
        WHEN 'pending' THEN 'ready'
        WHEN 'in_progress' THEN 'in_progress'
        WHEN 'blocked' THEN 'blocked'
        WHEN 'completed' THEN 'done'
        WHEN 'skipped' THEN 'canceled'
        WHEN 'canceled' THEN 'canceled'
        ELSE e.to_status
    END,
    e.note,
    e.from_title,
    e.to_title,
    e.authoring_revision,
    COALESCE(
        e.authoring_change,
        CASE
            WHEN e.guidance_before IS NOT NULL OR e.guidance_after IS NOT NULL
            THEN jsonb_strip_nulls(jsonb_build_object(
                'guidance_before', e.guidance_before,
                'guidance_after', e.guidance_after
            ))
            ELSE NULL
        END
    ),
    e.created_at
FROM plan_events e
JOIN plan_nodes n ON n.id = COALESCE(e.phase_id, e.plan_id);

CREATE TABLE plan_embeddings_v2 (
    node_id UUID PRIMARY KEY REFERENCES plan_nodes(id) ON DELETE CASCADE,
    content_hash TEXT NOT NULL,
    embedding_model TEXT NOT NULL,
    embedding_vector vector(1024) NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

INSERT INTO plan_embeddings_v2 (
    node_id, content_hash, embedding_model, embedding_vector, updated_at
)
SELECT DISTINCT ON (COALESCE(e.phase_id, e.plan_id))
    COALESCE(e.phase_id, e.plan_id) AS node_id,
    e.content_hash,
    e.embedding_model,
    e.embedding_vector,
    e.updated_at
FROM plan_embeddings e
JOIN plan_nodes n ON n.id = COALESCE(e.phase_id, e.plan_id)
ORDER BY COALESCE(e.phase_id, e.plan_id), e.updated_at DESC, e.id DESC;

-- Drop legacy functions and tables before swapping v2 tables into place
DROP FUNCTION IF EXISTS plan_turn_provenance(UUID);
DROP FUNCTION IF EXISTS visible_plans(text);

DROP TABLE plan_embeddings;
DROP TABLE plan_events;
DROP TABLE plan_attachments;
DROP TABLE plan_branch_anchors;
DROP TABLE plan_phases;
DROP TABLE plans;
DROP TABLE project_vision_revisions;

ALTER TABLE plan_attachments_v2 RENAME TO plan_attachments;
ALTER TABLE plan_events_v2 RENAME TO plan_events;
ALTER SEQUENCE plan_events_v2_id_seq RENAME TO plan_events_id_seq;
ALTER TABLE plan_embeddings_v2 RENAME TO plan_embeddings;

SELECT setval(
    pg_get_serial_sequence('plan_events', 'id'),
    COALESCE((SELECT MAX(id) FROM plan_events), 1),
    EXISTS (SELECT 1 FROM plan_events)
);

-- Indexes on swapped tables
CREATE UNIQUE INDEX plan_attachments_active_pty_uidx
    ON plan_attachments(pty_session_id)
    WHERE detached_at IS NULL;

CREATE UNIQUE INDEX plan_attachments_active_claimed_node_uidx
    ON plan_attachments(node_id)
    WHERE detached_at IS NULL AND claimed = TRUE;

CREATE INDEX plan_attachments_node_active_idx
    ON plan_attachments(node_id, attached_at)
    WHERE detached_at IS NULL;

CREATE INDEX plan_attachments_node_history_idx
    ON plan_attachments(node_id, attached_at);

CREATE INDEX plan_attachments_session_detached_idx
    ON plan_attachments(agent_session_uuid, detached_at)
    WHERE detached_at IS NOT NULL;

CREATE INDEX plan_events_node_created_idx
    ON plan_events(node_id, created_at DESC, id DESC);

CREATE INDEX plan_events_created_at_idx
    ON plan_events(created_at DESC, id DESC);

CREATE INDEX plan_embeddings_model_idx
    ON plan_embeddings(embedding_model);

-- ============================================================================
-- 4. Update Brain plan-event checkpoints and evidence locators to node_id
-- ============================================================================

ALTER TABLE brain_reviewed_plan_events RENAME COLUMN plan_id TO node_id;

DELETE FROM brain_reviewed_plan_events b
 USING (
     SELECT br.ctid,
            ROW_NUMBER() OVER (
                PARTITION BY br.event_id
                ORDER BY (br.node_id = e.node_id) DESC, br.reviewed_at ASC, br.node_id ASC
            ) AS rn
     FROM brain_reviewed_plan_events br
     JOIN plan_events e ON e.id = br.event_id
 ) ranked
 WHERE b.ctid = ranked.ctid
   AND ranked.rn > 1;

UPDATE brain_reviewed_plan_events b
   SET node_id = e.node_id
  FROM plan_events e
 WHERE e.id = b.event_id
   AND b.node_id <> e.node_id;

UPDATE brain_evidence b
   SET source_id = e.node_id
  FROM plan_events e
 WHERE b.source_kind = 'plan_event'
   AND e.id = b.source_position
   AND b.source_id <> e.node_id;

UPDATE brain_episode_evidence b
   SET source_id = e.node_id
  FROM plan_events e
 WHERE b.source_kind = 'plan_event'
   AND e.id = b.source_position
   AND b.source_id <> e.node_id;

UPDATE brain_inquiry_evidence b
   SET source_id = e.node_id
  FROM plan_events e
 WHERE b.source_kind = 'plan_event'
   AND e.id = b.source_position
   AND b.source_id <> e.node_id;

-- ============================================================================
-- 5. SQL helper functions for tenant visibility and turn provenance
-- ============================================================================

CREATE FUNCTION visible_plan_nodes(scope text)
RETURNS SETOF plan_nodes
LANGUAGE sql STABLE AS $$
    SELECT n.* FROM plan_nodes n WHERE owner_visible(n.owner_id, scope)
$$;

-- Resolve retained timeline turns for a node and its entire subtree.
CREATE FUNCTION plan_turn_provenance(target_node UUID)
RETURNS TABLE (node_id UUID, session_uuid UUID, turn_id BIGINT, kind TEXT, event_id BIGINT)
LANGUAGE SQL STABLE AS $$
    WITH RECURSIVE subtree AS (
        SELECT n.id, n.parent_id, n.created_at,
               n.created_by_pty_id, n.created_by_agent_session_uuid,
               ARRAY[n.id] AS path
        FROM plan_nodes n
        WHERE n.id = target_node
        UNION ALL
        SELECT c.id, c.parent_id, c.created_at,
               c.created_by_pty_id, c.created_by_agent_session_uuid,
               s.path || c.id
        FROM plan_nodes c
        JOIN subtree s ON c.parent_id = s.id
        WHERE NOT (c.id = ANY(s.path))
    ), audit AS (
        SELECT e.*
        FROM plan_events e
        JOIN subtree s ON s.id = e.node_id
    ), event_turns AS (
        SELECT e.id, e.node_id, e.change_detail, e.agent_session_uuid, turn.turn_id
        FROM audit e
        JOIN LATERAL (
            SELECT t.turn_id
            FROM timeline_turns t
            WHERE t.session_uuid = e.agent_session_uuid
              AND NOT t.is_sidechain_turn
              AND t.start_timestamp <= e.created_at
              AND t.end_timestamp >= e.created_at
            ORDER BY t.start_timestamp DESC, t.turn_id DESC
            LIMIT 1
        ) turn ON TRUE
    ), node_windows AS (
        SELECT e.node_id, e.to_state, e.created_at AS started,
               LEAD(e.created_at) OVER (PARTITION BY e.node_id ORDER BY e.created_at, e.id) AS ended
        FROM audit e
        WHERE e.to_state IS NOT NULL
    ), attached_turns AS (
        SELECT DISTINCT a.node_id AS attached_node_id, a.claimed,
                        t.session_uuid, t.turn_id, t.start_timestamp
        FROM plan_attachments a
        JOIN subtree s ON s.id = a.node_id
        JOIN pty_sessions pty ON pty.id = a.pty_session_id
        JOIN claude_sessions cs
          ON cs.session_uuid = a.agent_session_uuid
          OR (cs.pty_session_id = a.pty_session_id
              AND (a.agent_session_uuid IS NULL OR cs.started_at >= a.attached_at))
        JOIN timeline_turns t
          ON t.session_uuid = cs.session_uuid
         AND NOT t.is_sidechain_turn
         AND t.start_timestamp >= a.attached_at
         AND t.start_timestamp < COALESCE(LEAST(a.detached_at, pty.ended_at), 'infinity')
    ), attached_sources AS (
        SELECT t.attached_node_id, t.claimed, t.session_uuid, t.turn_id,
               (array_agg(DISTINCT w.node_id) FILTER (WHERE w.node_id IS NOT NULL))[1] AS active_node,
               count(DISTINCT w.node_id) FILTER (WHERE w.node_id IS NOT NULL) AS active_count
        FROM attached_turns t
        LEFT JOIN node_windows w
          ON NOT t.claimed
         AND t.attached_node_id = target_node
         AND w.to_state = 'in_progress'
         AND w.node_id <> target_node
         AND NOT EXISTS (SELECT 1 FROM plan_nodes ch WHERE ch.parent_id = w.node_id)
         AND t.start_timestamp >= w.started
         AND t.start_timestamp < COALESCE(w.ended, 'infinity')
        GROUP BY t.attached_node_id, t.claimed, t.session_uuid, t.turn_id
    ), draft_turns AS (
        SELECT t.session_uuid, t.turn_id
        FROM plan_nodes n
        LEFT JOIN LATERAL (
            SELECT MAX(a.detached_at) AS previous_end
            FROM plan_attachments a
            WHERE (a.agent_session_uuid = n.created_by_agent_session_uuid
                OR (a.agent_session_uuid IS NULL AND a.pty_session_id = n.created_by_pty_id))
              AND a.node_id NOT IN (SELECT id FROM subtree)
              AND a.attached_at < n.created_at
              AND a.detached_at <= n.created_at
        ) previous ON TRUE
        JOIN timeline_turns t
          ON t.session_uuid = n.created_by_agent_session_uuid
         AND NOT t.is_sidechain_turn
         AND t.start_timestamp < n.created_at
         AND t.start_timestamp >= COALESCE(previous.previous_end, '-infinity')
        WHERE n.id = target_node
          AND n.parent_id IS NULL
    )
    SELECT e.node_id, e.agent_session_uuid, e.turn_id, 'change'::TEXT, e.id
    FROM event_turns e
    UNION
    SELECT s.id, e.agent_session_uuid, e.turn_id, 'change'::TEXT, e.id
    FROM event_turns e
    CROSS JOIN LATERAL jsonb_array_elements(
        CASE
            WHEN jsonb_typeof(e.change_detail->'changes') = 'array'
            THEN e.change_detail->'changes'
            ELSE '[]'::jsonb
        END
    ) op
    JOIN subtree s ON s.id::text = op->>'id'
    WHERE op->>'op' IN ('edit_phase', 'add_phase', 'move_phase', 'retire_phase', 'record_evidence')
    UNION
    SELECT CASE
               WHEN a.claimed OR a.attached_node_id <> target_node THEN a.attached_node_id
               WHEN a.active_count = 1 THEN a.active_node
               ELSE target_node
           END,
           a.session_uuid, a.turn_id,
           CASE
               WHEN a.claimed OR a.attached_node_id <> target_node OR a.active_count > 0
               THEN 'execution'::TEXT
               ELSE 'planning_context'::TEXT
           END,
           NULL::BIGINT
    FROM attached_sources a
    UNION
    SELECT target_node, t.session_uuid, t.turn_id, 'planning_context'::TEXT, NULL::BIGINT
    FROM draft_turns t
$$;
