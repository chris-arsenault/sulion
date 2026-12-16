#![cfg(feature = "integration-tests")]

//! JSONL ingester integration tests. Exercise the full file-to-Postgres
//! path with synthetic .jsonl fixtures in a tempdir.

use std::io::Write;
use std::path::PathBuf;

use ring::digest;
use sulion::db;
use sulion::ingest::{
    backfill_canonical_blocks, backfill_timeline_projection, rebuild_ingest_derivatives, Ingester,
    IngesterConfig,
};
use uuid::Uuid;

const CODEX_RICH_LINEAGE_PARENT: &str = include_str!("fixtures/codex-rich-lineage-parent.jsonl");
const CODEX_RICH_LINEAGE_CHILD: &str = include_str!("fixtures/codex-rich-lineage-child.jsonl");

#[path = "ingester_integration/usage_records.rs"]
mod usage_records;

#[path = "ingester_integration/model_switches.rs"]
mod model_switches;

#[path = "ingester_integration/incremental_projection.rs"]
mod incremental_projection;

#[path = "ingester_integration/incremental_workload.rs"]
mod incremental_workload;

#[path = "ingester_integration/harness_compatibility.rs"]
mod harness_compatibility;

#[path = "ingester_integration/plan_commands.rs"]
mod plan_commands;

#[path = "ingester_integration/compaction.rs"]
mod compaction;

fn test_db_url() -> Option<String> {
    std::env::var("SULION_TEST_DB").ok()
}

fn hash_text(text: &str) -> String {
    let hash = digest::digest(&digest::SHA256, text.as_bytes());
    hash.as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

async fn fresh_pool() -> db::Pool {
    let url = test_db_url().expect("SULION_TEST_DB");
    let pool = db::connect(&url).await.expect("connect");
    sqlx::query(
        "TRUNCATE retrieval_embedding_backfills, retrieval_embedding_sources, retrieval_embeddings, \
         plan_events, plan_attachments, plan_phases, plans, session_activity_state, \
         events, ingester_state, ingest_jobs, claude_sessions, pty_sessions, repos, \
         workspaces, workspace_dirty_paths RESTART IDENTITY CASCADE",
    )
    .execute(&pool)
    .await
    .ok();
    db::run_migrations(&pool).await.expect("migrate");
    pool
}

struct Fixture {
    root: tempfile::TempDir,
    project_hash: String,
    session_uuid: Uuid,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().expect("tempdir");
        let project_hash = "mock-project-hash".to_string();
        let session_uuid = Uuid::new_v4();
        std::fs::create_dir_all(root.path().join(&project_hash)).unwrap();
        Self {
            root,
            project_hash,
            session_uuid,
        }
    }

    fn jsonl_path(&self) -> PathBuf {
        self.root
            .path()
            .join(&self.project_hash)
            .join(format!("{}.jsonl", self.session_uuid))
    }

    fn append(&self, chunk: &str) {
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.jsonl_path())
            .expect("open for append");
        f.write_all(chunk.as_bytes()).expect("write");
        f.flush().ok();
    }

    fn config(&self) -> IngesterConfig {
        IngesterConfig::new(self.root.path().to_path_buf())
    }
}

struct CodexFixture {
    claude_root: tempfile::TempDir,
    codex_root: tempfile::TempDir,
    session_uuid: Uuid,
}

impl CodexFixture {
    fn new() -> Self {
        let claude_root = tempfile::tempdir().expect("tempdir");
        let codex_root = tempfile::tempdir().expect("tempdir");
        let session_uuid = Uuid::new_v4();
        std::fs::create_dir_all(codex_root.path().join("2026").join("04").join("19")).unwrap();
        Self {
            claude_root,
            codex_root,
            session_uuid,
        }
    }

    fn jsonl_path(&self) -> PathBuf {
        self.codex_root
            .path()
            .join("2026")
            .join("04")
            .join("19")
            .join(format!(
                "rollout-2026-04-19T01-53-43-{}.jsonl",
                self.session_uuid
            ))
    }

    fn append(&self, chunk: &str) {
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.jsonl_path())
            .expect("open for append");
        f.write_all(chunk.as_bytes()).expect("write");
        f.flush().ok();
    }

    fn config(&self) -> IngesterConfig {
        IngesterConfig::new(self.claude_root.path().to_path_buf())
            .with_codex_sessions_dir(self.codex_root.path().to_path_buf())
    }
}

async fn event_count(pool: &db::Pool, session: Uuid) -> i64 {
    let (n,): (i64,) =
        sqlx::query_as("SELECT COUNT(*)::BIGINT FROM events WHERE session_uuid = $1")
            .bind(session)
            .fetch_one(pool)
            .await
            .unwrap();
    n
}

async fn committed_offset(pool: &db::Pool, session: Uuid) -> i64 {
    let row: Option<(i64,)> = sqlx::query_as(
        "SELECT last_committed_byte_offset FROM ingester_state WHERE session_uuid = $1",
    )
    .bind(session)
    .fetch_optional(pool)
    .await
    .unwrap();
    row.map(|(o,)| o).unwrap_or(0)
}

fn codex_rollout_path(root: &std::path::Path, session_uuid: Uuid) -> PathBuf {
    root.join("2026").join("04").join("19").join(format!(
        "rollout-2026-04-19T01-53-43-{}.jsonl",
        session_uuid
    ))
}

#[tokio::test]
async fn ingests_a_simple_event() {
    let pool = fresh_pool().await;
    let fx = Fixture::new();
    fx.append(r#"{"type":"user","timestamp":"2025-01-01T00:00:00Z","message":"hi"}"#);
    fx.append("\n");

    let ingester = Ingester::new();
    ingester.tick(&pool, &fx.config()).await.expect("tick");

    assert_eq!(event_count(&pool, fx.session_uuid).await, 1);
    let kinds: Vec<(String,)> =
        sqlx::query_as("SELECT kind FROM events WHERE session_uuid = $1 ORDER BY byte_offset")
            .bind(fx.session_uuid)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(kinds[0].0, "user");
}

#[tokio::test]
async fn ingests_a_codex_rollout_event_from_codex_sessions_dir() {
    let pool = fresh_pool().await;
    let fx = CodexFixture::new();
    fx.append(
        r#"{"ts":"2026-04-19T01:53:43.100Z","kind":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"hello from codex"}]}}"#,
    );
    fx.append("\n");

    Ingester::new().tick(&pool, &fx.config()).await.unwrap();

    assert_eq!(event_count(&pool, fx.session_uuid).await, 1);

    let (agent, project_hash): (String, Option<String>) =
        sqlx::query_as("SELECT agent, project_hash FROM claude_sessions WHERE session_uuid = $1")
            .bind(fx.session_uuid)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(agent, "codex");
    assert!(project_hash.is_none());

    let event: (String, String, String) = sqlx::query_as(
        "SELECT kind, COALESCE(speaker, ''), COALESCE(content_kind, '') \
           FROM events WHERE session_uuid = $1 ORDER BY byte_offset LIMIT 1",
    )
    .bind(fx.session_uuid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(event.0, "message");
    assert_eq!(event.1, "assistant");
    assert_eq!(event.2, "text");

    let block: (String, String) = sqlx::query_as(
        "SELECT kind, COALESCE(text, '') \
           FROM event_blocks WHERE session_uuid = $1 ORDER BY byte_offset, ord LIMIT 1",
    )
    .bind(fx.session_uuid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(block.0, "text");
    assert_eq!(block.1, "hello from codex");

    let source: (String, String, String) = sqlx::query_as(
        "SELECT source_family, source_kind, index_status \
           FROM retrieval_embedding_sources \
          WHERE session_uuid = $1 \
          ORDER BY source_key \
          LIMIT 1",
    )
    .bind(fx.session_uuid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(source.0, "event_block");
    assert_eq!(source.1, "assistant_text");
    assert_eq!(source.2, "pending");
}

#[tokio::test]
async fn projects_cache_aware_usage_without_double_counting_replayed_events() {
    let pool = fresh_pool().await;
    let claude = Fixture::new();
    claude.append(
        r#"{"type":"assistant","timestamp":"2026-04-19T01:00:00Z","message":{"model":"claude-sonnet-4","content":[],"usage":{"input_tokens":100,"cache_creation_input_tokens":2000,"cache_read_input_tokens":7000,"output_tokens":900}}}"#,
    );
    claude.append("\n");
    claude.append(
        r#"{"type":"assistant","timestamp":"2026-04-19T01:01:00Z","message":{"model":"claude-sonnet-4","content":[],"usage":{"input_tokens":200,"cache_creation_input_tokens":1000,"cache_read_input_tokens":8000,"output_tokens":800}}}"#,
    );
    claude.append("\n");
    // One API response split across two content-block lines: identical
    // message id + usage on both. Counted exactly once.
    claude.append(
        r#"{"type":"assistant","timestamp":"2026-04-19T01:02:00Z","message":{"id":"msg_dup","model":"claude-sonnet-4","content":[],"usage":{"input_tokens":50,"cache_read_input_tokens":500,"output_tokens":25}}}"#,
    );
    claude.append("\n");
    claude.append(
        r#"{"type":"assistant","timestamp":"2026-04-19T01:02:01Z","message":{"id":"msg_dup","model":"claude-sonnet-4","content":[],"usage":{"input_tokens":50,"cache_read_input_tokens":500,"output_tokens":25}}}"#,
    );
    claude.append("\n");

    let ingester = Ingester::new();
    ingester.tick(&pool, &claude.config()).await.unwrap();
    ingester.tick(&pool, &claude.config()).await.unwrap();

    // Standard input, cache writes, and cache reads stay disjoint; the
    // duplicated msg_dup line adds nothing.
    let claude_usage: (i64, i64, i64, i64, i64, i64, Option<i64>) = sqlx::query_as(
        "SELECT input_tokens, cached_input_tokens, cache_write_input_tokens, \
                cache_write_1h_input_tokens, output_tokens, total_tokens, context_tokens \
           FROM agent_session_usage WHERE session_uuid = $1",
    )
    .bind(claude.session_uuid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        claude_usage,
        (350, 15_500, 3_000, 0, 1_725, 20_575, Some(575))
    );

    // The daily snapshot mirrors the session's cumulative totals.
    let daily: (i64, i64) = sqlx::query_as(
        "SELECT total_tokens, cached_input_tokens FROM agent_usage_daily \
          WHERE session_uuid = $1 AND day = DATE '2026-04-19'",
    )
    .bind(claude.session_uuid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(daily, (20_575, 15_500));
    let claude_model_daily: (i64, i64, i64, i64, i64) = sqlx::query_as(
        "SELECT input_tokens, cached_input_tokens, cache_write_input_tokens, \
                cache_write_1h_input_tokens, output_tokens \
           FROM agent_model_usage_daily \
          WHERE session_uuid = $1 AND model = 'claude-sonnet-4'",
    )
    .bind(claude.session_uuid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(claude_model_daily, (350, 15_500, 3_000, 0, 1_725));

    let codex = CodexFixture::new();
    codex.append(
        r#"{"timestamp":"2026-04-19T02:00:00Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":29000,"cached_input_tokens":20000,"output_tokens":3000,"reasoning_output_tokens":1200,"total_tokens":32000},"last_token_usage":{"input_tokens":18000,"cached_input_tokens":15000,"output_tokens":2000,"reasoning_output_tokens":800,"total_tokens":20000},"model_context_window":100000}}}"#,
    );
    codex.append("\n");
    codex.append(
        r#"{"timestamp":"2026-04-19T02:01:00Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":42000,"cached_input_tokens":31000,"output_tokens":5000,"reasoning_output_tokens":1800,"total_tokens":47000},"last_token_usage":{"input_tokens":24000,"cached_input_tokens":19000,"output_tokens":2500,"reasoning_output_tokens":500,"total_tokens":26500},"model_context_window":100000}}}"#,
    );
    codex.append("\n");
    ingester.tick(&pool, &codex.config()).await.unwrap();

    let codex_usage: (i64, i64, i64, i64, i64, Option<i64>, Option<i64>) = sqlx::query_as(
        "SELECT input_tokens, cached_input_tokens, cache_write_input_tokens, \
                output_tokens, total_tokens, \
                context_tokens, model_context_window \
           FROM agent_session_usage WHERE session_uuid = $1",
    )
    .bind(codex.session_uuid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        codex_usage,
        (
            11_000,
            31_000,
            0,
            5_000,
            47_000,
            Some(26_000),
            Some(100_000)
        )
    );
    let codex_model_daily: (String, i64, i64, i64) = sqlx::query_as(
        "SELECT model, input_tokens, cached_input_tokens, output_tokens \
           FROM agent_model_usage_daily WHERE session_uuid = $1",
    )
    .bind(codex.session_uuid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        codex_model_daily,
        ("(unknown model)".to_string(), 11_000, 31_000, 5_000)
    );
}

#[tokio::test]
async fn startup_usage_repair_rebuilds_cache_write_categories_from_events() {
    let pool = fresh_pool().await;
    let claude = Fixture::new();
    claude.append(
        r#"{"type":"assistant","timestamp":"2026-04-19T01:00:00Z","message":{"id":"msg_priced","model":"claude-opus-5","content":[],"usage":{"input_tokens":100,"cache_creation_input_tokens":2000,"cache_creation":{"ephemeral_5m_input_tokens":500,"ephemeral_1h_input_tokens":1500},"cache_read_input_tokens":7000,"output_tokens":900}}}"#,
    );
    claude.append("\n");
    claude.append(
        r#"{"type":"assistant","timestamp":"2026-04-19T01:01:00Z","message":{"id":"msg_switched","model":"claude-fable-5","content":[],"usage":{"input_tokens":50,"cache_creation_input_tokens":100,"cache_creation":{"ephemeral_5m_input_tokens":100,"ephemeral_1h_input_tokens":0},"cache_read_input_tokens":1000,"output_tokens":200}}}"#,
    );
    claude.append("\n");

    let ingester = Ingester::new();
    ingester.tick(&pool, &claude.config()).await.unwrap();
    sqlx::query(
        "UPDATE agent_session_usage SET input_tokens = 0, cached_input_tokens = 0, \
            cache_write_input_tokens = 0, cache_write_1h_input_tokens = 0, \
            output_tokens = 0, total_tokens = 0 \
          WHERE session_uuid = $1",
    )
    .bind(claude.session_uuid)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("DELETE FROM agent_usage_daily WHERE session_uuid = $1")
        .bind(claude.session_uuid)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM ingest_projection_versions WHERE name = 'usage_projection'")
        .execute(&pool)
        .await
        .unwrap();

    let stats = sulion::ingest::run_required_startup_maintenance(&pool)
        .await
        .unwrap();
    assert_eq!(stats.usage_sessions_backfilled, 1);

    let rebuilt: (i64, i64, i64, i64, i64, i64) = sqlx::query_as(
        "SELECT input_tokens, cached_input_tokens, cache_write_input_tokens, \
                cache_write_1h_input_tokens, output_tokens, total_tokens \
           FROM agent_session_usage WHERE session_uuid = $1",
    )
    .bind(claude.session_uuid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(rebuilt, (150, 8_000, 600, 1_500, 1_100, 11_350));

    let daily: (i64, i64, i64, i64, i64) = sqlx::query_as(
        "SELECT input_tokens, cached_input_tokens, cache_write_input_tokens, \
                cache_write_1h_input_tokens, output_tokens \
           FROM agent_usage_daily WHERE session_uuid = $1",
    )
    .bind(claude.session_uuid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(daily, (150, 8_000, 600, 1_500, 1_100));
    let model_daily: Vec<(String, i64, i64, i64, i64, i64)> = sqlx::query_as(
        "SELECT model, input_tokens, cached_input_tokens, cache_write_input_tokens, \
                cache_write_1h_input_tokens, output_tokens \
           FROM agent_model_usage_daily WHERE session_uuid = $1 ORDER BY model",
    )
    .bind(claude.session_uuid)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        model_daily,
        vec![
            ("claude-fable-5".to_string(), 50, 1_000, 100, 0, 200),
            ("claude-opus-5".to_string(), 100, 7_000, 500, 1_500, 900),
        ]
    );
}

#[tokio::test]
async fn built_in_bot_and_its_subagent_stay_out_of_personal_history() -> anyhow::Result<()> {
    let storage = fresh_pool().await;
    let fx = Fixture::new();
    sqlx::query(
        "INSERT INTO claude_sessions(session_uuid,agent,tenant_id) VALUES ($1,'claude-code','sulion')",
    )
    .bind(fx.session_uuid)
    .execute(&storage)
    .await?;
    let line = r#"{"type":"user","timestamp":"2025-01-01T00:00:06Z","uuid":"u1","message":{"role":"user","content":"bot work"}}
"#;
    fx.append(line);
    let dir = fx
        .root
        .path()
        .join(&fx.project_hash)
        .join(fx.session_uuid.to_string())
        .join("subagents");
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join("agent-abc123.jsonl"), line)?;
    Ingester::new().tick(&storage, &fx.config()).await?;
    for (owner, expected) in [("personal", 0), ("sulion", 2)] {
        let view = db::scoped(&storage, owner).await?;
        let count: i64 = sqlx::query_scalar("SELECT COUNT(DISTINCT session_uuid) FROM events")
            .fetch_one(&view)
            .await?;
        assert_eq!(count, expected, "{owner}");
    }
    Ok(())
}

/// Claude background agents: the parent's Agent call plus a
/// `subagents/agent-*.jsonl` transcript linked by the meta file's
/// toolUseId must project a subagent onto the parent's task pair, and
/// pre-prompt attachments must not split the prompt from its work.
#[tokio::test]
async fn claude_agent_spawn_projects_subagent_onto_parent_pair() {
    let pool = fresh_pool().await;
    let fx = Fixture::new();

    // Attachment stamped 5ms before the prompt — the ordering that
    // previously seeded a decoy orphan turn.
    fx.append(
        r#"{"type":"attachment","timestamp":"2025-01-01T00:00:00.270Z","uuid":"att-1","isSidechain":false}"#,
    );
    fx.append("\n");
    fx.append(
        r#"{"type":"user","timestamp":"2025-01-01T00:00:00.275Z","uuid":"u1","message":{"role":"user","content":"survey both repos"}}"#,
    );
    fx.append("\n");
    fx.append(
        r#"{"type":"assistant","timestamp":"2025-01-01T00:00:05Z","uuid":"a1","message":{"role":"assistant","content":[{"type":"tool_use","id":"toolu_agent1","name":"Agent","input":{"description":"Survey ingest surface","subagent_type":"Explore","prompt":"go"}}]}}"#,
    );
    fx.append("\n");

    // The subagent transcript + meta beside it.
    let subagents_dir = fx
        .root
        .path()
        .join(&fx.project_hash)
        .join(fx.session_uuid.to_string())
        .join("subagents");
    std::fs::create_dir_all(&subagents_dir).unwrap();
    std::fs::write(
        subagents_dir.join("agent-abc123.meta.json"),
        r#"{"agentType":"Explore","description":"Survey ingest surface","toolUseId":"toolu_agent1","spawnDepth":1}"#,
    )
    .unwrap();
    std::fs::write(
        subagents_dir.join("agent-abc123.jsonl"),
        concat!(
            r#"{"type":"user","timestamp":"2025-01-01T00:00:06Z","uuid":"s-u1","parentUuid":null,"isSidechain":true,"agentId":"abc123","message":{"role":"user","content":"survey the ingest surface"}}"#,
            "\n",
            r#"{"type":"assistant","timestamp":"2025-01-01T00:00:07Z","uuid":"s-a1","parentUuid":"s-u1","isSidechain":true,"agentId":"abc123","message":{"role":"assistant","content":[{"type":"text","text":"surface surveyed"}]}}"#,
            "\n",
        ),
    )
    .unwrap();

    Ingester::new().tick(&pool, &fx.config()).await.unwrap();

    // The attachment joined the prompt turn instead of seeding an orphan.
    // The subagent's turns stay in its own session, stored as sidechain.
    let turns: Vec<(String, bool)> = sqlx::query_as(
        "SELECT preview, is_sidechain_turn FROM timeline_turns \
          WHERE session_uuid = $1 ORDER BY turn_ord",
    )
    .bind(fx.session_uuid)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(turns, vec![("survey both repos".to_string(), false)]);
    let child: Uuid = sqlx::query_scalar(
        "SELECT session_uuid FROM claude_sessions WHERE parent_session_uuid = $1",
    )
    .bind(fx.session_uuid)
    .fetch_one(&pool)
    .await
    .unwrap();
    let child_turns: Vec<(String, bool)> = sqlx::query_as(
        "SELECT preview, is_sidechain_turn FROM timeline_turns \
          WHERE session_uuid = $1 ORDER BY turn_ord",
    )
    .bind(child)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        child_turns,
        vec![("survey the ingest surface".to_string(), true)]
    );

    // The Agent pair canonicalizes as a task delegation referencing the
    // subagent's session.
    let (operation_type, operation_category, turn_id): (Option<String>, Option<String>, i64) =
        sqlx::query_as(
            "SELECT operation_type, operation_category, turn_id \
               FROM timeline_operations WHERE session_uuid = $1 AND pair_id = 'toolu_agent1'",
        )
        .bind(fx.session_uuid)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(operation_type.as_deref(), Some("task"));
    assert_eq!(operation_category.as_deref(), Some("delegate"));
    let turn = sulion::ingest::load_timeline_turn_detail(
        &pool,
        fx.session_uuid,
        turn_id,
        &Default::default(),
    )
    .await
    .unwrap()
    .unwrap();
    let subagent = turn.tool_pairs[0]
        .subagent
        .as_ref()
        .expect("subagent referenced on parent pair");
    assert_eq!(subagent.session_uuid, Some(child));
    assert_eq!(subagent.event_count, 2);
    assert_eq!(subagent.turn_count, 1);
    assert_eq!(subagent.title, "Agent log · Survey ingest surface");

    // The modal reads the child's turns by reference, and the sidechain view
    // lists them beside the parent's, attributed to the child session.
    let (_, referenced) =
        sulion::ingest::load_session_turns(&pool, child, None, &Default::default())
            .await
            .unwrap();
    assert_eq!(referenced.len(), 1);
    assert_eq!(referenced[0].preview, "survey the ingest surface");
    let sidechain = sulion::ingest::ProjectionFilters {
        show_sidechain: true,
        ..Default::default()
    };
    let listed = sulion::ingest::load_timeline_summary_response(&pool, fx.session_uuid, &sidechain)
        .await
        .unwrap();
    assert_eq!(
        listed
            .turns
            .iter()
            .map(|turn| (turn.preview.as_str(), turn.session_uuid))
            .collect::<Vec<_>>(),
        vec![
            ("survey both repos", None),
            ("survey the ingest surface", Some(child)),
        ],
    );

    // The child growing leaves the parent's rows alone; the reference reads
    // the child's totals.
    let parent_rows = || {
        let pool = pool.clone();
        let session = fx.session_uuid;
        async move {
            sqlx::query_scalar::<_, String>(
                "SELECT string_agg(xmin::TEXT, ',' ORDER BY k) FROM ( \
                     SELECT 'turn' || turn_id AS k, xmin FROM timeline_turns WHERE session_uuid = $1 \
                     UNION ALL \
                     SELECT 'op' || turn_id || ':' || operation_ord, xmin FROM timeline_operations \
                      WHERE session_uuid = $1) rows",
            )
            .bind(session)
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };
    let parent_before = parent_rows().await;
    let mut child_file = std::fs::OpenOptions::new()
        .append(true)
        .open(subagents_dir.join("agent-abc123.jsonl"))
        .unwrap();
    writeln!(
        child_file,
        r#"{{"type":"assistant","timestamp":"2025-01-01T00:00:08Z","uuid":"s-a2","parentUuid":"s-a1","isSidechain":true,"agentId":"abc123","message":{{"role":"assistant","content":[{{"type":"text","text":"more"}},{{"type":"tool_use","id":"child-read","name":"Read","input":{{"file_path":"src/ingest.rs"}}}}]}}}}"#
    )
    .unwrap();
    Ingester::new().tick(&pool, &fx.config()).await.unwrap();
    assert_eq!(parent_rows().await, parent_before);
    let turn = sulion::ingest::load_timeline_turn_detail(
        &pool,
        fx.session_uuid,
        turn_id,
        &Default::default(),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(turn.tool_pairs[0].subagent.as_ref().unwrap().event_count, 3);
    assert!(turn.tool_pairs[0]
        .subagent
        .as_ref()
        .unwrap()
        .latest_operation
        .as_deref()
        .unwrap()
        .ends_with("src/ingest.rs"));
}

#[tokio::test]
async fn codex_exec_with_embedded_patch_projects_as_content_creation() {
    let pool = fresh_pool().await;
    let fx = CodexFixture::new();
    let code = concat!(
        "const patch = \\\"*** Begin Patch\\\\n",
        "*** Add File: /repo/worlds/npc.rb\\\\n",
        "+npc :teren do\\\\n",
        "+end\\\\n",
        "*** End Patch\\\\n\\\";\\n",
        "await tools.apply_patch(patch);\\n",
        "const r = await tools.exec_command({\\\"cmd\\\":\\\"ruby lint\\\"});",
    );
    fx.append(&format!(
        r#"{{"ts":"2026-04-19T01:53:43.100Z","kind":"response_item","payload":{{"type":"custom_tool_call","name":"exec","call_id":"call-1","input":"{code}"}}}}"#,
    ));
    fx.append("\n");

    Ingester::new().tick(&pool, &fx.config()).await.unwrap();

    let (operation_type, operation_category, input): (
        Option<String>,
        Option<String>,
        Option<serde_json::Value>,
    ) = sqlx::query_as(
        "SELECT operation_type, operation_category, input \
           FROM timeline_operations WHERE session_uuid = $1",
    )
    .bind(fx.session_uuid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(operation_type.as_deref(), Some("apply_patch"));
    assert_eq!(operation_category.as_deref(), Some("create_content"));
    let input = input.expect("projected input");
    assert_eq!(input["command"].as_str(), Some("ruby lint"));
    assert_eq!(
        input["file_edits"][0]["path"].as_str(),
        Some("/repo/worlds/npc.rb"),
    );
    // Write-touch extraction for file_edits is covered by the
    // file_touches unit tests; this fixture session has no repo
    // binding, so no touch context exists here.
}

#[tokio::test]
async fn codex_code_mode_command_projects_and_repairs_as_rg_inspection() {
    let pool = fresh_pool().await;
    let fx = CodexFixture::new();
    let code = concat!(
        "const r = await tools.exec_command({cmd:\"rg -n needle src\",",
        "workdir:\"/repo\",\"yield_time_ms\":10000,max_output_tokens:4000});\n",
        "text(r.output);",
    );
    let event = serde_json::json!({
        "ts": "2026-04-19T01:53:43.100Z",
        "kind": "response_item",
        "payload": {
            "type": "custom_tool_call",
            "name": "exec",
            "call_id": "call-1",
            "input": code,
        }
    });
    fx.append(&serde_json::to_string(&event).unwrap());
    fx.append("\n");

    Ingester::new().tick(&pool, &fx.config()).await.unwrap();

    let projected: (Option<String>, Option<String>, Option<serde_json::Value>) = sqlx::query_as(
        "SELECT operation_type, operation_category, input \
           FROM timeline_operations WHERE session_uuid = $1",
    )
    .bind(fx.session_uuid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(projected.0.as_deref(), Some("rg"));
    assert_eq!(projected.1.as_deref(), Some("inspect"));
    assert_eq!(
        projected.2.as_ref().and_then(|input| input["cmd"].as_str()),
        Some("rg -n needle src"),
    );

    // Recreate the already-ingested shape produced before unquoted JS
    // object keys were supported, then exercise both startup repair
    // selectors against it.
    sqlx::query(
        "UPDATE event_blocks \
            SET tool_name_canonical = 'exec', \
                tool_input = jsonb_build_object('code', tool_input ->> 'code') \
          WHERE session_uuid = $1 AND kind = 'tool_use'",
    )
    .bind(fx.session_uuid)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE timeline_operations \
            SET name = 'exec', raw_name = 'exec', \
                operation_type = 'exec', operation_category = 'utility', \
                input = jsonb_build_object('code', input ->> 'code') \
          WHERE session_uuid = $1",
    )
    .bind(fx.session_uuid)
    .execute(&pool)
    .await
    .unwrap();

    let canonical = backfill_canonical_blocks(&pool, None).await.unwrap();
    assert_eq!(canonical.repaired, 1);
    assert_eq!(canonical.failed, 0);
    assert_eq!(backfill_timeline_projection(&pool, None).await.unwrap(), 1);

    let repaired: (Option<String>, Option<String>, Option<serde_json::Value>) = sqlx::query_as(
        "SELECT operation_type, operation_category, input \
           FROM timeline_operations WHERE session_uuid = $1",
    )
    .bind(fx.session_uuid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(repaired.0.as_deref(), Some("rg"));
    assert_eq!(repaired.1.as_deref(), Some("inspect"));
    assert_eq!(
        repaired.2.as_ref().and_then(|input| input["cmd"].as_str()),
        Some("rg -n needle src"),
    );
}

#[tokio::test]
async fn codex_fixture_preserves_subagent_lineage() {
    let pool = fresh_pool().await;
    let claude_root = tempfile::tempdir().unwrap();
    let codex_root = tempfile::tempdir().unwrap();
    let day_dir = codex_root.path().join("2026").join("04").join("19");
    std::fs::create_dir_all(&day_dir).unwrap();

    let parent = Uuid::parse_str("019da571-ab6d-72e2-94b2-4fc5544f53d2").unwrap();
    let child = Uuid::parse_str("019da789-c2a6-7f80-b71b-4dc90c7f1802").unwrap();
    std::fs::write(
        codex_rollout_path(codex_root.path(), parent),
        CODEX_RICH_LINEAGE_PARENT,
    )
    .unwrap();
    std::fs::write(
        codex_rollout_path(codex_root.path(), child),
        CODEX_RICH_LINEAGE_CHILD,
    )
    .unwrap();

    let cfg = IngesterConfig::new(claude_root.path().to_path_buf())
        .with_codex_sessions_dir(codex_root.path().to_path_buf());
    Ingester::new().tick(&pool, &cfg).await.unwrap();

    let (linked_parent,): (Option<Uuid>,) =
        sqlx::query_as("SELECT parent_session_uuid FROM claude_sessions WHERE session_uuid = $1")
            .bind(child)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(linked_parent, Some(parent));

    let spawn_edge: (Option<String>, Option<String>, Option<String>, bool) = sqlx::query_as(
        "SELECT event_uuid, parent_event_uuid, related_tool_use_id, is_sidechain \
           FROM events \
          WHERE session_uuid = $1 AND kind = 'collab_agent_spawn_end' \
          LIMIT 1",
    )
    .bind(parent)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        spawn_edge.0.as_deref(),
        Some("019da789-c2a6-7f80-b71b-4dc90c7f1802")
    );
    assert_eq!(
        spawn_edge.1.as_deref(),
        Some("019da788-46e5-7301-b02f-8a2e92f4f50f")
    );
    assert_eq!(
        spawn_edge.2.as_deref(),
        Some("call_P0iOvU7IErNYYbRM5pseMyPT")
    );
    assert!(!spawn_edge.3);

    let spawn_call: (Option<String>, Option<String>) = sqlx::query_as(
        "SELECT event_uuid, parent_event_uuid \
           FROM events \
          WHERE session_uuid = $1 AND kind = 'function_call' \
          LIMIT 1",
    )
    .bind(parent)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        spawn_call.0.as_deref(),
        Some("call_P0iOvU7IErNYYbRM5pseMyPT")
    );
    assert_eq!(
        spawn_call.1.as_deref(),
        Some("019da788-46e5-7301-b02f-8a2e92f4f50f")
    );

    let child_turn: (Option<String>, Option<String>, bool) = sqlx::query_as(
        "SELECT event_uuid, parent_event_uuid, is_sidechain \
           FROM events \
          WHERE session_uuid = $1 AND kind = 'turn_context' \
          LIMIT 1",
    )
    .bind(child)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        child_turn.0.as_deref(),
        Some("019da789-c2f8-7f20-98da-bb832a139ebd")
    );
    assert_eq!(
        child_turn.1.as_deref(),
        Some("019da789-c2a6-7f80-b71b-4dc90c7f1802")
    );
    assert!(child_turn.2);

    // The spawn call references the child session, whose own timeline holds
    // the subagent's turns.
    let linked: Vec<(String, Uuid)> = sqlx::query_as(
        "SELECT pair_id, child_session_uuid FROM timeline_child_links WHERE session_uuid = $1",
    )
    .bind(parent)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        linked,
        vec![("call_P0iOvU7IErNYYbRM5pseMyPT".to_string(), child)]
    );
    let child_previews: Vec<(String,)> =
        sqlx::query_as("SELECT preview FROM timeline_turns WHERE session_uuid = $1")
            .bind(child)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert!(
        child_previews
            .iter()
            .any(|(preview,)| preview == "(assistant) No edits made."),
        "child turns: {child_previews:?}"
    );
}

#[tokio::test]
async fn repo_timeline_excludes_codex_subagent_sessions_even_if_linked_to_pty() {
    let pool = fresh_pool().await;
    let claude_root = tempfile::tempdir().unwrap();
    let codex_root = tempfile::tempdir().unwrap();
    let day_dir = codex_root.path().join("2026").join("04").join("19");
    std::fs::create_dir_all(&day_dir).unwrap();

    let parent = Uuid::parse_str("019da571-ab6d-72e2-94b2-4fc5544f53d2").unwrap();
    let child = Uuid::parse_str("019da789-c2a6-7f80-b71b-4dc90c7f1802").unwrap();
    std::fs::write(
        codex_rollout_path(codex_root.path(), parent),
        CODEX_RICH_LINEAGE_PARENT,
    )
    .unwrap();
    std::fs::write(
        codex_rollout_path(codex_root.path(), child),
        CODEX_RICH_LINEAGE_CHILD,
    )
    .unwrap();

    let pty_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO pty_sessions (id, repo, working_dir, state) \
         VALUES ($1, 'repo-a', '/tmp/repo-a', 'live')",
    )
    .bind(pty_id)
    .execute(&pool)
    .await
    .unwrap();

    let cfg = IngesterConfig::new(claude_root.path().to_path_buf())
        .with_codex_sessions_dir(codex_root.path().to_path_buf());
    Ingester::new().tick(&pool, &cfg).await.unwrap();

    sqlx::query(
        "UPDATE claude_sessions \
            SET pty_session_id = $1 \
          WHERE session_uuid IN ($2, $3)",
    )
    .bind(pty_id)
    .bind(parent)
    .bind(child)
    .execute(&pool)
    .await
    .unwrap();

    let response =
        sulion::ingest::load_repo_timeline_summary_response(&pool, "repo-a", &Default::default())
            .await
            .unwrap();

    assert!(
        response
            .turns
            .iter()
            .any(|turn| turn.session_uuid == Some(parent)),
        "parent session should remain in repo timeline"
    );
    assert!(
        response
            .turns
            .iter()
            .all(|turn| turn.session_uuid != Some(child)),
        "subagent session should not become a first-class repo timeline session"
    );
}

#[tokio::test]
async fn claude_edit_tool_result_payload_is_persisted_canonically() {
    let pool = fresh_pool().await;
    let fx = Fixture::new();
    fx.append(
        r#"{"type":"assistant","timestamp":"2025-01-01T00:00:00Z","message":{"role":"assistant","content":[{"type":"tool_use","id":"toolu_edit_1","name":"Edit","input":{"file_path":"src/lib.rs"}}]}}"#,
    );
    fx.append("\n");
    fx.append(
        r#"{"type":"user","timestamp":"2025-01-01T00:00:01Z","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_edit_1","content":"","is_error":false}]},"toolUseResult":{"filePath":"src/lib.rs","oldString":"fn old() {}\n","newString":"fn new() {}\n","replaceAll":false,"structuredPatch":[{"oldString":"fn old() {}\n","newString":"fn new() {}\n"}]}}"#,
    );
    fx.append("\n");

    Ingester::new().tick(&pool, &fx.config()).await.unwrap();

    let tool_output: serde_json::Value = sqlx::query_scalar(
        "SELECT tool_output \
           FROM event_blocks \
          WHERE session_uuid = $1 AND kind = 'tool_result' \
          LIMIT 1",
    )
    .bind(fx.session_uuid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(tool_output["path"], "src/lib.rs");
    assert_eq!(tool_output["old_text"], "fn old() {}\n");
    assert_eq!(tool_output["new_text"], "fn new() {}\n");
    assert_eq!(tool_output["replace_all"], false);

    let result_payload: serde_json::Value = sqlx::query_scalar(
        "SELECT result_payload \
           FROM timeline_operations \
          WHERE session_uuid = $1 AND pair_id = 'toolu_edit_1' \
          LIMIT 1",
    )
    .bind(fx.session_uuid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(result_payload["path"], "src/lib.rs");
    assert_eq!(result_payload["old_text"], "fn old() {}\n");
    assert_eq!(result_payload["new_text"], "fn new() {}\n");

    let sources: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT source_family, source_kind, index_status \
           FROM retrieval_embedding_sources \
          WHERE session_uuid = $1 \
            AND source_family LIKE 'operation_%' \
          ORDER BY source_family, source_kind",
    )
    .bind(fx.session_uuid)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        sources,
        vec![(
            "operation_call".to_string(),
            "tool_call".to_string(),
            "pending".to_string(),
        )]
    );
}

#[tokio::test]
async fn incremental_projection_preserves_unchanged_operation_embeddings() {
    let pool = fresh_pool().await;
    let fx = Fixture::new();
    fx.append(
        r#"{"type":"user","timestamp":"2025-01-01T00:00:00Z","message":{"role":"user","content":"edit the file"}}"#,
    );
    fx.append("\n");
    fx.append(
        r#"{"type":"assistant","timestamp":"2025-01-01T00:00:01Z","message":{"role":"assistant","content":[{"type":"tool_use","id":"toolu_edit_1","name":"Edit","input":{"file_path":"src/lib.rs"}},{"type":"tool_use","id":"toolu_edit_2","name":"Edit","input":{"file_path":"src/unchanged.rs"}}]}}"#,
    );
    fx.append("\n");

    let ingester = Ingester::new();
    ingester.tick(&pool, &fx.config()).await.unwrap();

    let (call_key, content_hash, turn_id, operation_ord, canonical_text): (
        String,
        String,
        i64,
        i32,
        String,
    ) = sqlx::query_as(
        "SELECT s.source_key, s.content_hash, s.turn_id, s.operation_ord, \
                concat_ws(' ', o.name, o.raw_name, o.operation_type, o.operation_category, \
                          left(o.input::TEXT, 300)) AS canonical_text \
           FROM retrieval_embedding_sources s \
           JOIN timeline_operations o \
             ON o.session_uuid = s.session_uuid \
            AND o.turn_id = s.turn_id \
            AND o.operation_ord = s.operation_ord \
          WHERE s.session_uuid = $1 AND s.source_family = 'operation_call' \
            AND s.operation_ord = 0",
    )
    .bind(fx.session_uuid)
    .fetch_one(&pool)
    .await
    .unwrap();
    let unchanged_operation_version_before: String = sqlx::query_scalar(
        "SELECT xmin::TEXT FROM timeline_operations \
          WHERE session_uuid = $1 AND turn_id = $2 AND operation_ord = 1",
    )
    .bind(fx.session_uuid)
    .bind(turn_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(content_hash, hash_text(&canonical_text));
    sqlx::query(
        "UPDATE retrieval_embedding_sources \
            SET index_status = 'indexed', indexed_at = NOW() \
          WHERE source_key = $1",
    )
    .bind(&call_key)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO retrieval_embeddings \
            (source_kind, source_key, session_uuid, turn_id, operation_ord, content_hash, \
             embedding_model, embedding_dimensions, embedding_vector) \
         VALUES ('tool_call', $1, $2, $3, $4, $5, 'test-model', 768, array_fill(0.5::REAL, ARRAY[768])::vector)",
    )
    .bind(&call_key)
    .bind(fx.session_uuid)
    .bind(turn_id)
    .bind(operation_ord)
    .bind(&content_hash)
    .execute(&pool)
    .await
    .unwrap();
    let call_version_before: String = sqlx::query_scalar(
        "SELECT xmin::TEXT FROM retrieval_embedding_sources WHERE source_key = $1",
    )
    .bind(&call_key)
    .fetch_one(&pool)
    .await
    .unwrap();

    fx.append(
        r#"{"type":"user","timestamp":"2025-01-01T00:00:02Z","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_edit_1","content":"updated src/lib.rs","is_error":false}]}}"#,
    );
    fx.append("\n");
    ingester.tick(&pool, &fx.config()).await.unwrap();

    let (call_status, call_version_after): (String, String) = sqlx::query_as(
        "SELECT index_status, xmin::TEXT \
           FROM retrieval_embedding_sources \
          WHERE source_key = $1",
    )
    .bind(&call_key)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(call_status, "indexed");
    assert_eq!(call_version_after, call_version_before);
    let unchanged_operation_version_after: String = sqlx::query_scalar(
        "SELECT xmin::TEXT FROM timeline_operations \
          WHERE session_uuid = $1 AND turn_id = $2 AND operation_ord = 1",
    )
    .bind(fx.session_uuid)
    .bind(turn_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        unchanged_operation_version_after,
        unchanged_operation_version_before
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM retrieval_embeddings WHERE source_key = $1",
        )
        .bind(&call_key)
        .fetch_one(&pool)
        .await
        .unwrap(),
        1
    );

    let result_source_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) \
           FROM retrieval_embedding_sources \
          WHERE session_uuid = $1 AND source_family = 'operation_result'",
    )
    .bind(fx.session_uuid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(result_source_count, 0);
}

#[tokio::test]
async fn append_rebuilds_only_the_affected_projection_suffix() {
    let pool = fresh_pool().await;
    let fx = Fixture::new();
    fx.append(
        r#"{"type":"user","timestamp":"2025-01-01T00:00:00Z","message":{"role":"user","content":"first prompt"}}"#,
    );
    fx.append("\n");
    fx.append(
        r#"{"type":"assistant","timestamp":"2025-01-01T00:00:01Z","message":{"role":"assistant","content":[{"type":"text","text":"first answer"}]}}"#,
    );
    fx.append("\n");
    fx.append(
        r#"{"type":"user","timestamp":"2025-01-01T00:00:02Z","message":{"role":"user","content":"second prompt"}}"#,
    );
    fx.append("\n");
    fx.append(
        r#"{"type":"assistant","timestamp":"2025-01-01T00:00:03Z","message":{"role":"assistant","content":[{"type":"text","text":"second answer"}]}}"#,
    );
    fx.append("\n");

    let ingester = Ingester::new();
    ingester.tick(&pool, &fx.config()).await.unwrap();

    let turns: Vec<(i64, i32, String, i32)> = sqlx::query_as(
        "SELECT turn_id, turn_ord, preview, event_count \
           FROM timeline_turns \
          WHERE session_uuid = $1 \
          ORDER BY turn_ord ASC",
    )
    .bind(fx.session_uuid)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(turns.len(), 2);
    assert_eq!(turns[0].2, "first prompt");
    assert_eq!(turns[1].2, "second prompt");

    sqlx::query(
        "UPDATE timeline_turns \
            SET preview = 'sentinel-first-turn-was-not-rebuilt' \
          WHERE session_uuid = $1 AND turn_id = $2",
    )
    .bind(fx.session_uuid)
    .bind(turns[0].0)
    .execute(&pool)
    .await
    .unwrap();

    fx.append(
        r#"{"type":"assistant","timestamp":"2025-01-01T00:00:04Z","message":{"role":"assistant","content":[{"type":"text","text":"second follow-up"}]}}"#,
    );
    fx.append("\n");
    ingester.tick(&pool, &fx.config()).await.unwrap();

    let updated: Vec<(i64, i32, String, i32)> = sqlx::query_as(
        "SELECT turn_id, turn_ord, preview, event_count \
           FROM timeline_turns \
          WHERE session_uuid = $1 \
          ORDER BY turn_ord ASC",
    )
    .bind(fx.session_uuid)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(updated.len(), 2);
    assert_eq!(updated[0].0, turns[0].0);
    assert_eq!(updated[0].1, 0);
    assert_eq!(updated[0].2, "sentinel-first-turn-was-not-rebuilt");
    assert_eq!(updated[1].0, turns[1].0);
    assert_eq!(updated[1].1, 1);
    assert_eq!(updated[1].2, "second prompt");
    assert_eq!(updated[1].3, 3);
}

#[tokio::test]
async fn claude_task_notifications_collapse_into_primary_projected_turns() {
    let pool = fresh_pool().await;
    let fx = Fixture::new();
    fx.append(
        r#"{"type":"user","timestamp":"2025-01-01T00:00:00Z","message":{"role":"user","content":"start the background work"}}"#,
    );
    fx.append("\n");
    fx.append(
        r#"{"type":"assistant","timestamp":"2025-01-01T00:00:01Z","message":{"role":"assistant","content":[{"type":"text","text":"started"}]}}"#,
    );
    fx.append("\n");
    fx.append(
        r#"{"type":"user","timestamp":"2025-01-01T00:00:02Z","origin":{"kind":"task-notification"},"message":{"role":"user","content":"<task-notification>\n<task-id>bg-1</task-id>\n<status>completed</status>\n</task-notification>"}}"#,
    );
    fx.append("\n");
    fx.append(
        r#"{"type":"assistant","timestamp":"2025-01-01T00:00:03Z","message":{"role":"assistant","content":[{"type":"text","text":"the background work completed"}]}}"#,
    );
    fx.append("\n");
    fx.append(
        r#"{"type":"user","timestamp":"2025-01-01T00:00:04Z","message":{"role":"user","content":"summarize the result"}}"#,
    );
    fx.append("\n");
    fx.append(
        r#"{"type":"assistant","timestamp":"2025-01-01T00:00:05Z","message":{"role":"assistant","content":[{"type":"text","text":"summary"}]}}"#,
    );
    fx.append("\n");

    Ingester::new().tick(&pool, &fx.config()).await.unwrap();

    let turns: Vec<(String, Option<String>, i32)> = sqlx::query_as(
        "SELECT preview, user_prompt_text, event_count \
           FROM timeline_turns \
          WHERE session_uuid = $1 \
          ORDER BY turn_ord ASC",
    )
    .bind(fx.session_uuid)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(turns.len(), 2);
    assert_eq!(turns[0].0, "start the background work");
    assert_eq!(turns[0].1.as_deref(), Some("start the background work"));
    assert_eq!(turns[0].2, 4);
    assert_eq!(turns[1].0, "summarize the result");

    sqlx::query(
        "UPDATE timeline_turns \
            SET preview = 'sentinel-stale-task-notification-projection' \
          WHERE session_uuid = $1 AND turn_ord = 0",
    )
    .bind(fx.session_uuid)
    .execute(&pool)
    .await
    .unwrap();

    assert_eq!(backfill_timeline_projection(&pool, None).await.unwrap(), 1);
    let repaired_preview: String = sqlx::query_scalar(
        "SELECT preview \
           FROM timeline_turns \
          WHERE session_uuid = $1 AND turn_ord = 0",
    )
    .bind(fx.session_uuid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(repaired_preview, "start the background work");
}

#[tokio::test]
async fn clean_files_are_filtered_before_session_upsert() {
    let pool = fresh_pool().await;
    let root = tempfile::tempdir().expect("tempdir");
    let project_hash = "mock-project-hash".to_string();
    std::fs::create_dir_all(root.path().join(&project_hash)).unwrap();
    let clean_session = Uuid::new_v4();
    let dirty_session = Uuid::new_v4();
    let clean_path = root
        .path()
        .join(&project_hash)
        .join(format!("{clean_session}.jsonl"));
    let dirty_path = root
        .path()
        .join(&project_hash)
        .join(format!("{dirty_session}.jsonl"));
    std::fs::write(
        &clean_path,
        r#"{"type":"user","timestamp":"2025-01-01T00:00:00Z","message":{"role":"user","content":"clean"}}"#,
    )
    .unwrap();
    std::fs::OpenOptions::new()
        .append(true)
        .open(&clean_path)
        .unwrap()
        .write_all(b"\n")
        .unwrap();

    let ingester = Ingester::new();
    let cfg = IngesterConfig::new(root.path().to_path_buf());
    ingester.tick(&pool, &cfg).await.unwrap();
    assert_eq!(event_count(&pool, clean_session).await, 1);

    sqlx::query("UPDATE claude_sessions SET agent = 'sentinel-agent' WHERE session_uuid = $1")
        .bind(clean_session)
        .execute(&pool)
        .await
        .unwrap();
    std::fs::write(
        &dirty_path,
        r#"{"type":"user","timestamp":"2025-01-01T00:00:01Z","message":{"role":"user","content":"dirty"}}"#,
    )
    .unwrap();
    std::fs::OpenOptions::new()
        .append(true)
        .open(&dirty_path)
        .unwrap()
        .write_all(b"\n")
        .unwrap();

    ingester.tick(&pool, &cfg).await.unwrap();

    let (agent,): (String,) =
        sqlx::query_as("SELECT agent FROM claude_sessions WHERE session_uuid = $1")
            .bind(clean_session)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(agent, "sentinel-agent");
    assert_eq!(event_count(&pool, dirty_session).await, 1);
}

#[tokio::test]
async fn partial_trailing_line_is_not_committed() {
    let pool = fresh_pool().await;
    let fx = Fixture::new();
    // One complete line, followed by a partial (no trailing newline).
    fx.append(r#"{"type":"user","timestamp":"2025-01-01T00:00:00Z"}"#);
    fx.append("\n");
    fx.append(r#"{"type":"assistant","timestamp":"2025-01-01T00:00:01Z"#);

    let ingester = Ingester::new();
    ingester.tick(&pool, &fx.config()).await.unwrap();
    assert_eq!(
        event_count(&pool, fx.session_uuid).await,
        1,
        "partial line must not be ingested"
    );

    // Complete the partial line; next tick picks it up.
    fx.append(r#""}"#);
    fx.append("\n");

    ingester.tick(&pool, &fx.config()).await.unwrap();
    assert_eq!(
        event_count(&pool, fx.session_uuid).await,
        2,
        "newly-completed line should be ingested on the next tick"
    );
}

#[tokio::test]
async fn unknown_event_type_is_stored_with_unknown_kind() {
    let pool = fresh_pool().await;
    let fx = Fixture::new();
    fx.append(r#"{"type":"new_event_type_from_the_future","timestamp":"2025-01-01T00:00:00Z"}"#);
    fx.append("\n");
    fx.append(r#"{"no_type_field":"oops","timestamp":"2025-01-01T00:00:01Z"}"#);
    fx.append("\n");

    let ingester = Ingester::new();
    ingester.tick(&pool, &fx.config()).await.unwrap();

    let kinds: Vec<(String,)> =
        sqlx::query_as("SELECT kind FROM events WHERE session_uuid = $1 ORDER BY byte_offset")
            .bind(fx.session_uuid)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(kinds.len(), 2);
    // First keeps its (unknown-to-us) kind; second stored as "unknown".
    assert_eq!(kinds[0].0, "new_event_type_from_the_future");
    assert_eq!(kinds[1].0, "unknown");
}

#[tokio::test]
async fn malformed_line_is_skipped_without_stalling() {
    let pool = fresh_pool().await;
    let fx = Fixture::new();
    fx.append(r#"{"type":"user","timestamp":"2025-01-01T00:00:00Z"}"#);
    fx.append("\n");
    fx.append("this is not json\n");
    fx.append(r#"{"type":"assistant","timestamp":"2025-01-01T00:00:02Z"}"#);
    fx.append("\n");

    let ingester = Ingester::new();
    ingester.tick(&pool, &fx.config()).await.unwrap();

    assert_eq!(event_count(&pool, fx.session_uuid).await, 2);
    let committed = committed_offset(&pool, fx.session_uuid).await;
    let file_len = std::fs::metadata(fx.jsonl_path()).unwrap().len() as i64;
    assert_eq!(
        committed, file_len,
        "offset must have advanced past the malformed line"
    );
}

#[tokio::test]
async fn restart_resumes_from_committed_offset_without_duplicates() {
    let pool = fresh_pool().await;
    let fx = Fixture::new();
    for i in 0..5 {
        fx.append(&format!(
            r#"{{"type":"user","timestamp":"2025-01-01T00:00:0{i}Z","n":{i}}}"#
        ));
        fx.append("\n");
    }

    let first = Ingester::new();
    first.tick(&pool, &fx.config()).await.unwrap();
    assert_eq!(event_count(&pool, fx.session_uuid).await, 5);

    // Simulate a restart: fresh ingester instance, same DB.
    let second = Ingester::new();
    second.tick(&pool, &fx.config()).await.unwrap();
    assert_eq!(
        event_count(&pool, fx.session_uuid).await,
        5,
        "restart must not re-insert already-committed events",
    );

    // Append more, tick again, verify only new ones added.
    fx.append(r#"{"type":"user","timestamp":"2025-01-01T00:00:09Z","n":9}"#);
    fx.append("\n");

    second.tick(&pool, &fx.config()).await.unwrap();
    assert_eq!(event_count(&pool, fx.session_uuid).await, 6);
}

#[tokio::test]
async fn claude_sessions_row_is_created_with_project_hash() {
    let pool = fresh_pool().await;
    let fx = Fixture::new();
    fx.append(r#"{"type":"user","timestamp":"2025-01-01T00:00:00Z"}"#);
    fx.append("\n");

    Ingester::new().tick(&pool, &fx.config()).await.unwrap();

    let row: Option<(String,)> =
        sqlx::query_as("SELECT project_hash FROM claude_sessions WHERE session_uuid = $1")
            .bind(fx.session_uuid)
            .fetch_optional(&pool)
            .await
            .unwrap();
    assert_eq!(row.unwrap().0, fx.project_hash);
}

#[tokio::test]
async fn reindex_preserves_correlated_terminal_association() {
    let pool = fresh_pool().await;
    let fx = Fixture::new();
    let pty_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO pty_sessions (id, repo, working_dir, state) \
         VALUES ($1, 'repo-a', '/tmp/repo-a', 'live')",
    )
    .bind(pty_id)
    .execute(&pool)
    .await
    .unwrap();
    sulion::correlate::apply(
        &pool,
        &sulion::correlate::CorrelateMsg {
            pty_id,
            session_uuid: fx.session_uuid,
            agent: "claude-code".to_string(),
        },
    )
    .await
    .unwrap();
    fx.append(r#"{"type":"user","timestamp":"2025-01-01T00:00:00Z"}"#);
    fx.append("\n");

    Ingester::new().tick(&pool, &fx.config()).await.unwrap();
    assert_eq!(event_count(&pool, fx.session_uuid).await, 1);

    let stats = rebuild_ingest_derivatives(&pool).await.unwrap();
    assert_eq!(stats.sessions_rebuilt, 1);
    assert_eq!(stats.events_preserved, 1);
    assert_eq!(stats.canonical_events_rebuilt, 1);
    assert_eq!(stats.timeline_sessions_rebuilt, 1);
    assert_eq!(event_count(&pool, fx.session_uuid).await, 1);

    let reset_row: (Option<Uuid>, Option<String>, Option<Uuid>) = sqlx::query_as(
        "SELECT pty_session_id, project_hash, parent_session_uuid \
           FROM claude_sessions \
          WHERE session_uuid = $1",
    )
    .bind(fx.session_uuid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(reset_row.0, Some(pty_id));
    assert_eq!(reset_row.1.as_deref(), Some(fx.project_hash.as_str()));
    assert!(reset_row.2.is_none());

    Ingester::new().tick(&pool, &fx.config()).await.unwrap();
    let replayed_row: (Option<Uuid>, Option<String>) = sqlx::query_as(
        "SELECT pty_session_id, project_hash \
           FROM claude_sessions \
          WHERE session_uuid = $1",
    )
    .bind(fx.session_uuid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(event_count(&pool, fx.session_uuid).await, 1);
    assert_eq!(replayed_row.0, Some(pty_id));
    assert_eq!(replayed_row.1.as_deref(), Some(fx.project_hash.as_str()));
}

#[tokio::test]
async fn ingest_restores_current_pty_link_when_session_row_was_lost() {
    let pool = fresh_pool().await;
    let fx = Fixture::new();
    let pty_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO pty_sessions \
         (id, repo, working_dir, state, current_session_uuid, current_session_agent) \
         VALUES ($1, 'repo-a', '/tmp/repo-a', 'live', $2, 'claude-code')",
    )
    .bind(pty_id)
    .bind(fx.session_uuid)
    .execute(&pool)
    .await
    .unwrap();
    fx.append(r#"{"type":"user","timestamp":"2025-01-01T00:00:00Z"}"#);
    fx.append("\n");

    Ingester::new().tick(&pool, &fx.config()).await.unwrap();

    let (linked_pty,): (Option<Uuid>,) =
        sqlx::query_as("SELECT pty_session_id FROM claude_sessions WHERE session_uuid = $1")
            .bind(fx.session_uuid)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(linked_pty, Some(pty_id));
}

#[tokio::test]
async fn non_uuid_filename_is_skipped() {
    let pool = fresh_pool().await;
    let fx = Fixture::new();
    let bogus_path = fx
        .root
        .path()
        .join(&fx.project_hash)
        .join("not-a-uuid.jsonl");
    std::fs::write(
        &bogus_path,
        r#"{"type":"user"}
"#,
    )
    .unwrap();

    Ingester::new().tick(&pool, &fx.config()).await.unwrap();

    let (n,): (i64,) = sqlx::query_as("SELECT COUNT(*)::BIGINT FROM events")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(n, 0, "non-uuid filename should be skipped entirely");
}

#[tokio::test]
async fn compaction_event_links_parent_session_uuid() {
    let pool = fresh_pool().await;
    let fx = Fixture::new();
    let parent = Uuid::new_v4();
    // First event in a compacted session flags itself as a summary and
    // carries the prior session's uuid.
    let line = format!(
        r#"{{"type":"summary","timestamp":"2025-01-01T00:00:00Z","isCompactSummary":true,"leafUuid":"{parent}"}}"#
    );
    fx.append(&line);
    fx.append("\n");

    Ingester::new().tick(&pool, &fx.config()).await.unwrap();

    let (linked,): (Option<Uuid>,) =
        sqlx::query_as("SELECT parent_session_uuid FROM claude_sessions WHERE session_uuid = $1")
            .bind(fx.session_uuid)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(linked, Some(parent));
}

#[tokio::test]
async fn compaction_linkage_uses_parent_session_uuid_field_too() {
    let pool = fresh_pool().await;
    let fx = Fixture::new();
    let parent = Uuid::new_v4();
    let line = format!(
        r#"{{"type":"user","timestamp":"2025-01-01T00:00:00Z","parentSessionUuid":"{parent}"}}"#
    );
    fx.append(&line);
    fx.append("\n");

    Ingester::new().tick(&pool, &fx.config()).await.unwrap();

    let (linked,): (Option<Uuid>,) =
        sqlx::query_as("SELECT parent_session_uuid FROM claude_sessions WHERE session_uuid = $1")
            .bind(fx.session_uuid)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(linked, Some(parent));
}

#[tokio::test]
async fn compaction_linkage_ignored_when_self_referencing() {
    let pool = fresh_pool().await;
    let fx = Fixture::new();
    // An event with parentSessionUuid equal to the current session shouldn't
    // create a self-link.
    let self_uuid = fx.session_uuid;
    let line = format!(
        r#"{{"type":"user","timestamp":"2025-01-01T00:00:00Z","parentSessionUuid":"{self_uuid}"}}"#
    );
    fx.append(&line);
    fx.append("\n");

    Ingester::new().tick(&pool, &fx.config()).await.unwrap();

    let (linked,): (Option<Uuid>,) =
        sqlx::query_as("SELECT parent_session_uuid FROM claude_sessions WHERE session_uuid = $1")
            .bind(fx.session_uuid)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(linked.is_none());
}

#[tokio::test]
async fn file_truncation_resets_offset() {
    let pool = fresh_pool().await;
    let fx = Fixture::new();
    fx.append(r#"{"type":"user","timestamp":"2025-01-01T00:00:00Z"}"#);
    fx.append("\n");

    Ingester::new().tick(&pool, &fx.config()).await.unwrap();
    assert_eq!(event_count(&pool, fx.session_uuid).await, 1);
    let first_offset = committed_offset(&pool, fx.session_uuid).await;
    assert!(first_offset > 0);

    // Truncate + replace with a smaller content.
    std::fs::write(fx.jsonl_path(), "").unwrap();

    // First tick after truncation resets the offset; second tick re-ingests.
    Ingester::new().tick(&pool, &fx.config()).await.unwrap();
    assert_eq!(committed_offset(&pool, fx.session_uuid).await, 0);
}

#[tokio::test]
async fn transcript_backlog_records_a_visible_catchup_job() {
    let pool = fresh_pool().await;
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("mock-project-hash");
    std::fs::create_dir_all(&project).unwrap();
    for i in 0..12 {
        let session = Uuid::new_v4();
        std::fs::write(
            project.join(format!("{session}.jsonl")),
            format!(
                "{{\"type\":\"user\",\"timestamp\":\"2025-01-01T00:00:{i:02}Z\",\"uuid\":\"u{i}\",\"message\":{{\"role\":\"user\",\"content\":\"hello\"}}}}\n",
            ),
        )
        .unwrap();
    }

    let ingester = Ingester::new();
    let cfg = IngesterConfig::new(root.path().to_path_buf());

    // The backlog tick opens a catch-up job and leaves it running: new
    // dirty files may appear before the next scan.
    ingester.tick(&pool, &cfg).await.unwrap();
    let (status, total): (String, Option<i64>) = sqlx::query_as(
        "SELECT status, progress_total FROM ingest_jobs \
          WHERE name = 'transcript_catchup_claude-code'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(status, "running");
    assert_eq!(total, Some(12));

    // A caught-up tick closes it with the full count.
    ingester.tick(&pool, &cfg).await.unwrap();
    let jobs = sulion::ingest::jobs::list_jobs(&pool).await.unwrap();
    assert!(jobs.active.is_empty());
    let job = jobs
        .recent
        .iter()
        .find(|job| job.name == "transcript_catchup_claude-code")
        .expect("finished catch-up job listed");
    assert_eq!(job.status, "completed");
    assert_eq!(job.progress_current, 12);

    // A fresh ingester (process restart) interrupts a job the previous
    // process left running instead of letting it dangle.
    sqlx::query(
        "UPDATE ingest_jobs SET status = 'running', finished_at = NULL \
          WHERE name = 'transcript_catchup_claude-code'",
    )
    .execute(&pool)
    .await
    .unwrap();
    Ingester::new().tick(&pool, &cfg).await.unwrap();
    let (status,): (String,) = sqlx::query_as(
        "SELECT status FROM ingest_jobs WHERE name = 'transcript_catchup_claude-code'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(status, "interrupted");
}
