//! The durable database dump that gates every purge cycle.
//!
//! Only tables the archive objects do not already cover: plans, sessions,
//! settings, identities, the rollups, and the per-session skeletons. The
//! transcript-derived tables are excluded because they are what the cycle is
//! about to delete and what the session objects preserve; the code index is
//! excluded because its worker rebuilds it from source checkouts.

use std::collections::BTreeMap;

use anyhow::{anyhow, Context};
use chrono::Utc;
use serde::Serialize;
use tokio::process::Command;

use super::store::ObjectStore;

pub const DUMP_PREFIX: &str = "db";

const EXCLUDED_TABLES: &[&str] = &[
    "events",
    "event_blocks",
    "timeline_turns",
    "timeline_operations",
    "timeline_file_touches",
    "timeline_items",
    "timeline_message_usage",
    "timeline_child_links",
    "retrieval_embeddings",
    "retrieval_embedding_sources",
    "retrieval_embedding_backfills",
    "brain_canonical_blocks",
    "brain_embeddings",
    "code_roots",
    "code_files",
    "code_symbols",
    "code_references",
    "code_imports",
    "code_index_jobs",
];

#[derive(Debug, Clone, Serialize)]
pub struct DumpOutcome {
    pub key: String,
    pub bytes: i64,
}

/// pg_dump reads base tables, bypassing the service search path. Dump schema
/// and global data, then stream the personal views into the same snapshot
/// before pg_dump adds constraints. No tenant rows go to the archive store.
pub async fn dump_durable_tables(store: &ObjectStore, db_url: &str) -> anyhow::Result<DumpOutcome> {
    use futures::TryStreamExt;
    use sqlx::Connection;
    use std::io::Write;
    let pg_dump = crate::config::env_optional("SULION_PG_DUMP").unwrap_or_else(|| "pg_dump".into());
    let mut conn = sqlx::PgConnection::connect(db_url).await?;
    let mut tx = conn.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    let snapshot: String = sqlx::query_scalar("SELECT pg_export_snapshot()")
        .fetch_one(&mut *tx)
        .await?;
    let scoped: Vec<(String, String)> = sqlx::query_as(
        "SELECT v.table_name,string_agg(quote_ident(c.column_name),',' ORDER BY c.ordinal_position)
         FROM information_schema.views v JOIN information_schema.tables t
         ON t.table_schema='public' AND t.table_name=v.table_name AND t.table_type='BASE TABLE'
         JOIN information_schema.columns c ON c.table_schema='public' AND c.table_name=t.table_name
         WHERE v.table_schema='sulion_scope' AND c.is_generated='NEVER' GROUP BY v.table_name",
    )
    .fetch_all(&mut *tx)
    .await?;
    anyhow::ensure!(
        scoped.iter().any(|(t, _)| t == "claude_sessions"),
        "tenant views unavailable"
    );
    let temp = tempfile::NamedTempFile::new()?;
    let mut stream = zstd::Encoder::new(temp.as_file(), 6)?;
    for post in [false, true] {
        let mut cmd = Command::new(&pg_dump);
        cmd.args([
            "--format=plain",
            "--no-owner",
            "--no-privileges",
            "--snapshot",
            &snapshot,
            "--dbname",
            db_url,
        ]);
        if post {
            cmd.arg("--section=post-data");
        } else {
            cmd.args([
                "--section=pre-data",
                "--section=data",
                "--clean",
                "--if-exists",
            ]);
            for name in EXCLUDED_TABLES
                .iter()
                .copied()
                .chain(scoped.iter().map(|(t, _)| t.as_str()))
                .chain(["tenants", "tenant_mail_grants", "tenant_ingest_heartbeat"])
            {
                cmd.arg("--exclude-table-data")
                    .arg(format!("public.{name}"));
            }
        }
        let mut child = cmd
            .stdout(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .with_context(|| format!("spawn {pg_dump}"))?;
        let mut stdout = child.stdout.take().context("dump stdout")?;
        let mut buf = vec![0; 65536];
        loop {
            let n = tokio::io::AsyncReadExt::read(&mut stdout, &mut buf).await?;
            if n == 0 {
                break;
            }
            stream.write_all(&buf[..n])?;
        }
        let status = child.wait().await?;
        anyhow::ensure!(status.success(), "pg_dump failed: {status}");
        if post {
            break;
        }
        writeln!(stream, "INSERT INTO public.tenants VALUES ('personal');")?;
        for (name, cols) in &scoped {
            if EXCLUDED_TABLES.contains(&name.as_str()) || name.starts_with("tenant_") {
                continue;
            }
            writeln!(stream, "COPY public.{name} ({cols}) FROM stdin;")?;
            let query = format!("COPY (SELECT {cols} FROM sulion_scope.{name}) TO STDOUT");
            let mut rows = tx.copy_out_raw(&query).await?;
            while let Some(row) = rows.try_next().await? {
                stream.write_all(&row)?
            }
            writeln!(stream, "\\.")?;
        }
    }
    stream.finish()?;
    tx.commit().await?;
    let bytes = std::fs::metadata(temp.path())?.len() as i64;
    if bytes == 0 {
        anyhow::bail!("{pg_dump} produced an empty dump");
    }
    let key = format!(
        "{DUMP_PREFIX}/sulion-durable-{}.sql.zst",
        Utc::now().format("%Y-%m-%dT%H%M%SZ")
    );
    let mut metadata = BTreeMap::new();
    metadata.insert("format".to_string(), "postgres-sql-zstd".to_string());
    metadata.insert("bytes".to_string(), bytes.to_string());
    store
        .put_file(&key, temp.path(), &metadata)
        .await
        .with_context(|| format!("upload {key}"))?;
    let head = store
        .head(&key)
        .await?
        .ok_or_else(|| anyhow!("{key} is absent after upload"))?;
    if head.content_length != bytes {
        anyhow::bail!(
            "{key}: stored {} bytes, uploaded {bytes}",
            head.content_length
        );
    }
    Ok(DumpOutcome { key, bytes })
}
