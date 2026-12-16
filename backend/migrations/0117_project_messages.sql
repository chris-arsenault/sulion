ALTER TABLE session_owners ADD COLUMN project_role text;

CREATE TABLE agent_messages (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    sender_id uuid NOT NULL REFERENCES session_owners(id),
    repo text NOT NULL,
    recipient text NOT NULL,
    body text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX agent_messages_repo_id ON agent_messages(repo, id);
