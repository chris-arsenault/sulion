-- A single shared session graph. Only ingest and migration work read across
-- tenants. Tenant services resolve the same SQL against views in sulion_scope.
CREATE TABLE tenants (
    id text PRIMARY KEY CHECK (id ~ '^[a-z][a-z0-9_-]{0,62}$')
);
INSERT INTO tenants VALUES ('personal');
CREATE TABLE tenant_members (
    identity uuid NOT NULL UNIQUE DEFAULT gen_random_uuid(), controller boolean NOT NULL DEFAULT false,
    tenant_id text REFERENCES tenants, member text CHECK(member ~ '^[a-z][a-z0-9_-]{0,62}$'),
    PRIMARY KEY (tenant_id,member)
);
CREATE TABLE tenant_runs (
    id uuid PRIMARY KEY,
    tenant_id text NOT NULL, member text NOT NULL,
    FOREIGN KEY(tenant_id,member) REFERENCES tenant_members,
    cwd text NOT NULL CHECK (left(cwd,1)='/'),
    model text NOT NULL, started_at timestamptz NOT NULL DEFAULT now(),
    ended_at timestamptz, status text NOT NULL DEFAULT 'running',
    output text NOT NULL DEFAULT ''
);
CREATE INDEX tenant_runs_cwd ON tenant_runs(cwd,started_at DESC);
CREATE TABLE tenant_mail_grants (
    sender_tenant text, sender text, recipient_tenant text, recipient text,
    FOREIGN KEY(sender_tenant,sender) REFERENCES tenant_members,
    FOREIGN KEY(recipient_tenant,recipient) REFERENCES tenant_members,
    PRIMARY KEY(sender_tenant,sender,recipient_tenant,recipient)
);
CREATE TABLE tenant_messages (
    id uuid PRIMARY KEY, thread uuid NOT NULL, parent uuid REFERENCES tenant_messages,
    sender_tenant text NOT NULL, sender text NOT NULL, recipient_tenant text NOT NULL, recipient text NOT NULL,
    FOREIGN KEY(sender_tenant,sender) REFERENCES tenant_members,
    FOREIGN KEY(recipient_tenant,recipient) REFERENCES tenant_members,
    sent_at timestamptz NOT NULL DEFAULT now(), read_at timestamptz,
    body text NOT NULL CHECK(length(trim(body)) BETWEEN 1 AND 32768)
);
CREATE INDEX tenant_inbox ON tenant_messages(recipient_tenant,recipient,sent_at DESC);

CREATE SCHEMA IF NOT EXISTS sulion_scope;
CREATE FUNCTION public.sulion_tenant() RETURNS text LANGUAGE sql STABLE AS $$
    SELECT coalesce(nullif(current_setting('sulion.tenant',true),''),'personal')
$$;

ALTER TABLE claude_sessions ADD COLUMN tenant_id text DEFAULT 'personal' REFERENCES tenants,
    ADD COLUMN tenant_run_id uuid REFERENCES tenant_runs;
ALTER TABLE claude_sessions ALTER COLUMN tenant_id SET DEFAULT sulion_tenant();
CREATE INDEX tenant_session_idx ON claude_sessions(tenant_id,session_uuid) WHERE tenant_id <> 'personal';
CREATE INDEX tenant_run_idx ON claude_sessions(tenant_run_id) WHERE tenant_run_id IS NOT NULL;

CREATE VIEW sulion_scope.claude_sessions AS SELECT * FROM public.claude_sessions
    WHERE tenant_id=sulion_tenant() WITH LOCAL CHECK OPTION;

-- Scope direct entry points too. Many readers (including reindex, Brain and
-- tool detail) have no reason to join the session table themselves.
DO $$
DECLARE r record;
BEGIN
 FOR r IN SELECT DISTINCT table_name FROM information_schema.columns WHERE table_schema='public'
   AND column_name='session_uuid' AND table_name NOT IN ('claude_sessions','timeline_child_links')
 LOOP
   EXECUTE format('CREATE VIEW sulion_scope.%1$I AS SELECT * FROM public.%1$I x
     WHERE (x.session_uuid IS NULL AND sulion_tenant()=''personal'')
        OR x.session_uuid IN (SELECT session_uuid FROM sulion_scope.claude_sessions)',r.table_name);
 END LOOP;
END $$;
CREATE VIEW sulion_scope.timeline_child_links AS
 SELECT * FROM public.timeline_child_links WHERE session_uuid IN (SELECT session_uuid FROM sulion_scope.claude_sessions)
 AND child_session_uuid IN (SELECT session_uuid FROM sulion_scope.claude_sessions);

-- A tenant-bound pool supplies defaults for authored records, including
-- history and derived data with no session foreign key.
DO $$
DECLARE t text;
BEGIN
 FOREACH t IN ARRAY ARRAY[
   'plans','plan_phases','plan_events','plan_attachments','plan_branch_anchors',
   'pty_sessions','session_activity_state','submitted_prompts','ingest_jobs',
   'brain_memories','brain_revisions','brain_evidence','brain_relations','brain_embeddings',
   'brain_episodes','brain_episode_evidence','brain_inquiries','brain_inquiry_evidence',
   'brain_recall_events','brain_recall_event_revisions','brain_observations',
   'brain_reconciliation_reviews','brain_recall_feedback','brain_harness_file_links',
   'usage_daily_rollup','file_activity_daily','archive_requests','retrieval_embedding_backfills'
 ] LOOP
   EXECUTE format('ALTER TABLE public.%I ADD COLUMN tenant_id text NOT NULL DEFAULT ''personal'' REFERENCES tenants',t);
   EXECUTE format('ALTER TABLE public.%I ALTER COLUMN tenant_id SET DEFAULT sulion_tenant()',t);
   EXECUTE format('CREATE VIEW sulion_scope.%1$I AS SELECT * FROM public.%1$I
     WHERE tenant_id=sulion_tenant() WITH LOCAL CHECK OPTION',t);
 END LOOP;
END $$;
CREATE VIEW sulion_scope.tenant_runs AS SELECT * FROM public.tenant_runs
 WHERE tenant_id=sulion_tenant() WITH LOCAL CHECK OPTION;
CREATE VIEW sulion_scope.tenant_members AS SELECT * FROM public.tenant_members
 WHERE tenant_id=sulion_tenant() WITH LOCAL CHECK OPTION;
CREATE VIEW sulion_scope.tenant_messages AS SELECT * FROM public.tenant_messages
 WHERE sender_tenant=sulion_tenant() OR recipient_tenant=sulion_tenant();

-- Decide ownership before the first event is visible. Native correlation
-- (including late parent links) and transcript replay use the same identity.
CREATE FUNCTION assign_session_tenant() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE owner_id text; owner_run uuid;
BEGIN
    IF NEW.tenant_run_id IS NOT NULL THEN
        SELECT tenant_id INTO STRICT owner_id FROM public.tenant_runs WHERE id=NEW.tenant_run_id;
        NEW.tenant_id:=owner_id;
    END IF;
    IF NEW.parent_session_uuid IS NOT NULL THEN
        SELECT tenant_id,tenant_run_id INTO owner_id,owner_run FROM public.claude_sessions
          WHERE session_uuid=NEW.parent_session_uuid;
        IF FOUND THEN
            IF NEW.tenant_run_id IS NOT NULL AND owner_id<>NEW.tenant_id THEN
                RAISE EXCEPTION 'conflicting parent tenant';
            END IF;
            NEW.tenant_id:=owner_id;
            NEW.tenant_run_id:=coalesce(NEW.tenant_run_id,owner_run);
        END IF;
    END IF;
    IF TG_OP='UPDATE' AND OLD.tenant_id IS NOT NULL AND OLD.tenant_id IS DISTINCT FROM NEW.tenant_id THEN
        RAISE EXCEPTION 'conflicting session tenant';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER session_ownership BEFORE INSERT OR UPDATE OF parent_session_uuid,tenant_run_id,tenant_id
ON claude_sessions FOR EACH ROW EXECUTE FUNCTION assign_session_tenant();
CREATE TABLE tenant_ingest_heartbeat(singleton boolean PRIMARY KEY DEFAULT true CHECK(singleton), checked_at timestamptz NOT NULL);

-- NULL means unclaimed. Keep all events durable, including children that
-- arrive first, but no service tenant can see them until correlation.
CREATE FUNCTION inherit_session_tenant() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    UPDATE public.claude_sessions SET tenant_id=NEW.tenant_id,tenant_run_id=NEW.tenant_run_id
     WHERE parent_session_uuid=NEW.session_uuid AND tenant_id IS NULL;
    RETURN NULL;
END $$;
CREATE INDEX unclaimed_children ON claude_sessions(parent_session_uuid) WHERE tenant_id IS NULL;
CREATE TRIGGER resolve_descendants AFTER INSERT OR UPDATE OF tenant_id,tenant_run_id,parent_session_uuid ON claude_sessions
 FOR EACH ROW WHEN (NEW.tenant_id IS NOT NULL) EXECUTE FUNCTION inherit_session_tenant();
