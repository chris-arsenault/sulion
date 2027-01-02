-- Add first-class node kind ('capability' | 'task') to plan_nodes (extends ADR 0046).

LOCK TABLE plan_nodes IN ACCESS EXCLUSIVE MODE;

ALTER TABLE plan_nodes
    ADD COLUMN kind TEXT NOT NULL DEFAULT 'task'
        CHECK (kind IN ('capability', 'task'));

ALTER TABLE plan_nodes DROP CONSTRAINT IF EXISTS plan_nodes_state_check;
ALTER TABLE plan_nodes
    ADD CONSTRAINT plan_nodes_state_check CHECK (
        (kind = 'capability' AND state IN ('draft', 'active', 'canceled'))
        OR (kind = 'task' AND state IN ('draft', 'ready', 'in_progress', 'blocked', 'done', 'canceled'))
    );

CREATE INDEX plan_nodes_repo_kind_open_state_idx
    ON plan_nodes(repo_name, kind, state)
    WHERE state NOT IN ('done', 'canceled');
