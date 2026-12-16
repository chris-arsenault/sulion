-- Only migrations provision tenants. A tenant's root owns records created
-- without a terminal (including knowledge written on its behalf).
CREATE TABLE tenants (id text PRIMARY KEY CHECK (id ~ '^[a-z][a-z0-9_-]*$'), root_id uuid NOT NULL UNIQUE DEFAULT gen_random_uuid());
INSERT INTO tenants(id) VALUES ('personal'),('sulion'),('testament');
CREATE TABLE session_owners (
    id uuid PRIMARY KEY,
    tenant_id text NOT NULL REFERENCES tenants(id)
);
INSERT INTO session_owners SELECT root_id,id FROM tenants;
INSERT INTO session_owners SELECT id,'personal' FROM pty_sessions;

CREATE FUNCTION tenant_root(scope text) RETURNS uuid LANGUAGE sql STABLE AS
$$ SELECT root_id FROM tenants WHERE id=scope $$;
CREATE FUNCTION owner_visible(owner uuid, scope text) RETURNS boolean LANGUAGE sql STABLE AS
$$ SELECT EXISTS(SELECT FROM session_owners WHERE id=owner AND (scope='*' OR tenant_id=scope)) $$;

ALTER TABLE brain_job_schedules ADD COLUMN requested_repo text;
ALTER TABLE claude_sessions ADD COLUMN owner_id uuid REFERENCES session_owners(id);
-- Historical registered jobs take precedence over later terminal attachments.
UPDATE claude_sessions s SET owner_id=tenant_root('sulion')
FROM brain_cognition_sessions b WHERE b.session_uuid=s.session_uuid;
WITH RECURSIVE bot(id) AS (
    SELECT session_uuid FROM brain_cognition_sessions
    UNION
    SELECT c.session_uuid FROM claude_sessions c JOIN bot ON c.parent_session_uuid=bot.id
)
UPDATE claude_sessions SET owner_id=tenant_root('sulion')
WHERE session_uuid IN (SELECT id FROM bot) AND owner_id IS NULL;
UPDATE claude_sessions s SET owner_id=coalesce(
    (SELECT id FROM session_owners WHERE id=s.pty_session_id),tenant_root('personal'))
WHERE owner_id IS NULL;

-- The controller reserves a bot owner before dispatch. Ordinary shell creation
-- also covers older nodes during a rolling deployment.
CREATE FUNCTION own_terminal() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO session_owners VALUES(NEW.id,'personal') ON CONFLICT DO NOTHING;
    RETURN NEW;
END $$;
CREATE TRIGGER own_terminal BEFORE INSERT ON pty_sessions FOR EACH ROW EXECUTE FUNCTION own_terminal();

-- Correlation can arrive after ingestion or change on resume. Freeze the first
-- known owner. A child arriving before its parent remains hidden until claimed.
CREATE FUNCTION own_conversation() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP='UPDATE' AND OLD.owner_id IS NOT NULL THEN
        NEW.owner_id:=OLD.owner_id;
    ELSIF NEW.owner_id IS NULL THEN
        SELECT owner_id INTO NEW.owner_id FROM claude_sessions WHERE session_uuid=NEW.parent_session_uuid;
        IF NEW.owner_id IS NULL THEN
            SELECT id INTO NEW.owner_id FROM session_owners WHERE id=NEW.pty_session_id;
        END IF;
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER own_conversation BEFORE INSERT OR UPDATE OF pty_session_id,parent_session_uuid,owner_id ON claude_sessions
FOR EACH ROW EXECUTE FUNCTION own_conversation();
CREATE INDEX unowned_children ON claude_sessions(parent_session_uuid) WHERE owner_id IS NULL;
CREATE FUNCTION own_children() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.owner_id IS NOT NULL AND (TG_OP='INSERT' OR OLD.owner_id IS NULL) THEN
        UPDATE claude_sessions SET owner_id=NEW.owner_id WHERE parent_session_uuid=NEW.session_uuid AND owner_id IS NULL;
    END IF;
    RETURN NULL;
END $$;
CREATE TRIGGER own_children AFTER INSERT OR UPDATE OF pty_session_id,parent_session_uuid,owner_id ON claude_sessions
FOR EACH ROW EXECUTE FUNCTION own_children();

CREATE FUNCTION visible_sessions(scope text) RETURNS SETOF claude_sessions LANGUAGE sql STABLE AS
$$ SELECT s.* FROM claude_sessions s JOIN session_owners o ON o.id=s.owner_id WHERE scope='*' OR o.tenant_id=scope $$;

ALTER TABLE brain_memories ADD COLUMN owner_id uuid NOT NULL DEFAULT tenant_root('personal') REFERENCES session_owners(id);
ALTER TABLE brain_episodes ADD COLUMN owner_id uuid NOT NULL DEFAULT tenant_root('personal') REFERENCES session_owners(id);
ALTER TABLE brain_observations ADD COLUMN owner_id uuid NOT NULL DEFAULT tenant_root('personal') REFERENCES session_owners(id);
ALTER TABLE brain_inquiries ADD COLUMN owner_id uuid NOT NULL DEFAULT tenant_root('personal') REFERENCES session_owners(id);
CREATE FUNCTION visible_memories(scope text) RETURNS SETOF brain_memories LANGUAGE sql STABLE AS
$$ SELECT m.* FROM brain_memories m JOIN session_owners o ON o.id=m.owner_id WHERE scope='*' OR o.tenant_id=scope $$;
CREATE FUNCTION visible_episodes(scope text) RETURNS SETOF brain_episodes LANGUAGE sql STABLE AS
$$ SELECT e.* FROM brain_episodes e JOIN session_owners o ON o.id=e.owner_id WHERE scope='*' OR o.tenant_id=scope $$;
CREATE FUNCTION visible_inquiries(scope text) RETURNS SETOF brain_inquiries LANGUAGE sql STABLE AS
$$ SELECT i.* FROM brain_inquiries i JOIN session_owners o ON o.id=i.owner_id WHERE scope='*' OR o.tenant_id=scope $$;
CREATE FUNCTION visible_plans(scope text) RETURNS SETOF plans LANGUAGE sql STABLE AS
$$ SELECT p.* FROM plans p WHERE owner_visible(coalesce(p.created_by_pty_id,tenant_root('personal')),scope) $$;

-- Reindex jobs retain their scope after the caller exits.
ALTER TABLE retrieval_embedding_backfills ADD COLUMN owner_id uuid NOT NULL
    DEFAULT tenant_root('personal') REFERENCES session_owners(id);
CREATE FUNCTION visible_recalls(scope text) RETURNS SETOF brain_recall_events LANGUAGE sql STABLE AS
$$ SELECT e.* FROM brain_recall_events e LEFT JOIN claude_sessions s ON s.session_uuid=e.agent_session_uuid
   WHERE owner_visible(CASE WHEN e.pty_session_id IS NOT NULL THEN e.pty_session_id
      WHEN e.agent_session_uuid IS NOT NULL THEN s.owner_id ELSE tenant_root('personal') END,scope) $$;
