-- Reverse 0114 in SQLx's migration transaction. Keep both migration records.
-- Stop before removing ownership if the installation has any tenant data.
SET LOCAL search_path = public, pg_catalog;
SET LOCAL lock_timeout = '5s';
LOCK TABLE tenants, tenant_members, tenant_runs, tenant_messages,
    tenant_mail_grants, claude_sessions IN SHARE MODE;

DO $$
BEGIN
    IF EXISTS (SELECT FROM tenants WHERE id <> 'personal')
       OR EXISTS (SELECT FROM tenant_members)
       OR EXISTS (SELECT FROM tenant_runs)
       OR EXISTS (SELECT FROM tenant_messages)
       OR EXISTS (SELECT FROM tenant_mail_grants)
       OR EXISTS (SELECT FROM claude_sessions WHERE tenant_id IS DISTINCT FROM 'personal'
                  OR tenant_run_id IS NOT NULL) THEN
        RAISE EXCEPTION 'Tenant activity or unclaimed history exists';
    END IF;
END $$;

-- Name the views explicitly so that unexpected dependencies stop the rollback.
DROP VIEW sulion_scope.agent_model_switches,
    sulion_scope.agent_model_usage_daily,
    sulion_scope.agent_session_metadata,
    sulion_scope.agent_session_usage,
    sulion_scope.agent_usage_daily,
    sulion_scope.agent_usage_responses,
    sulion_scope.archive_requests,
    sulion_scope.brain_canonical_blocks,
    sulion_scope.brain_cognition_sessions,
    sulion_scope.brain_embeddings,
    sulion_scope.brain_episode_evidence,
    sulion_scope.brain_episodes,
    sulion_scope.brain_evidence,
    sulion_scope.brain_harness_file_links,
    sulion_scope.brain_inquiries,
    sulion_scope.brain_inquiry_evidence,
    sulion_scope.brain_memories,
    sulion_scope.brain_observations,
    sulion_scope.brain_recall_event_revisions,
    sulion_scope.brain_recall_events,
    sulion_scope.brain_recall_feedback,
    sulion_scope.brain_reconciliation_reviews,
    sulion_scope.brain_relations,
    sulion_scope.brain_reviewed_turns,
    sulion_scope.brain_revisions,
    sulion_scope.claude_sessions,
    sulion_scope.closed_topic_sessions,
    sulion_scope.event_blocks,
    sulion_scope.events,
    sulion_scope.file_activity_contributions,
    sulion_scope.file_activity_daily,
    sulion_scope.future_prompt_session_state,
    sulion_scope.future_prompts,
    sulion_scope.ingest_jobs,
    sulion_scope.ingester_state,
    sulion_scope.notifications,
    sulion_scope.plan_attachments,
    sulion_scope.plan_branch_anchors,
    sulion_scope.plan_events,
    sulion_scope.plan_phases,
    sulion_scope.plans,
    sulion_scope.pty_sessions,
    sulion_scope.retrieval_embedding_backfills,
    sulion_scope.retrieval_embedding_sources,
    sulion_scope.retrieval_embeddings,
    sulion_scope.session_activity_state,
    sulion_scope.session_topics,
    sulion_scope.submitted_prompts,
    sulion_scope.tenant_members,
    sulion_scope.tenant_messages,
    sulion_scope.tenant_runs,
    sulion_scope.timeline_child_links,
    sulion_scope.timeline_file_touches,
    sulion_scope.timeline_items,
    sulion_scope.timeline_message_usage,
    sulion_scope.timeline_operations,
    sulion_scope.timeline_session_state,
    sulion_scope.timeline_turns,
    sulion_scope.usage_daily_rollup,
    sulion_scope.usage_rollup_contributions;
DROP SCHEMA sulion_scope;
DROP TRIGGER resolve_descendants ON claude_sessions;
DROP TRIGGER session_ownership ON claude_sessions;
DROP FUNCTION inherit_session_tenant(), assign_session_tenant();
ALTER TABLE claude_sessions DROP COLUMN tenant_run_id, DROP COLUMN tenant_id;
ALTER TABLE plans DROP COLUMN tenant_id;
ALTER TABLE plan_phases DROP COLUMN tenant_id;
ALTER TABLE plan_events DROP COLUMN tenant_id;
ALTER TABLE plan_attachments DROP COLUMN tenant_id;
ALTER TABLE plan_branch_anchors DROP COLUMN tenant_id;
ALTER TABLE pty_sessions DROP COLUMN tenant_id;
ALTER TABLE session_activity_state DROP COLUMN tenant_id;
ALTER TABLE submitted_prompts DROP COLUMN tenant_id;
ALTER TABLE ingest_jobs DROP COLUMN tenant_id;
ALTER TABLE brain_memories DROP COLUMN tenant_id;
ALTER TABLE brain_revisions DROP COLUMN tenant_id;
ALTER TABLE brain_evidence DROP COLUMN tenant_id;
ALTER TABLE brain_relations DROP COLUMN tenant_id;
ALTER TABLE brain_embeddings DROP COLUMN tenant_id;
ALTER TABLE brain_episodes DROP COLUMN tenant_id;
ALTER TABLE brain_episode_evidence DROP COLUMN tenant_id;
ALTER TABLE brain_inquiries DROP COLUMN tenant_id;
ALTER TABLE brain_inquiry_evidence DROP COLUMN tenant_id;
ALTER TABLE brain_recall_events DROP COLUMN tenant_id;
ALTER TABLE brain_recall_event_revisions DROP COLUMN tenant_id;
ALTER TABLE brain_observations DROP COLUMN tenant_id;
ALTER TABLE brain_reconciliation_reviews DROP COLUMN tenant_id;
ALTER TABLE brain_recall_feedback DROP COLUMN tenant_id;
ALTER TABLE brain_harness_file_links DROP COLUMN tenant_id;
ALTER TABLE usage_daily_rollup DROP COLUMN tenant_id;
ALTER TABLE file_activity_daily DROP COLUMN tenant_id;
ALTER TABLE archive_requests DROP COLUMN tenant_id;
ALTER TABLE retrieval_embedding_backfills DROP COLUMN tenant_id;
DROP FUNCTION sulion_tenant();
DROP TABLE tenant_ingest_heartbeat, tenant_messages, tenant_mail_grants, tenant_runs, tenant_members, tenants;
