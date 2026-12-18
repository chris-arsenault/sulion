-- The tenant root owns the shared document. Individual sessions author revisions.
CREATE TABLE project_vision_revisions (
    owner_id uuid NOT NULL REFERENCES session_owners(id),
    repo text NOT NULL,
    revision bigint NOT NULL CHECK (revision > 0),
    author_id uuid NOT NULL REFERENCES session_owners(id),
    body text NOT NULL CHECK (length(trim(body)) > 0),
    review text,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (owner_id, repo, revision)
);
