use super::embeddings::{hash_text, EMBEDDING_HTTP_MAX_BATCH};
use super::*;

#[derive(sqlx::FromRow)]
struct NodeIndexRow {
    node_id: Uuid,
    parent_title: Option<String>,
    title: String,
    body: String,
    acceptance: String,
    blocked_reason: Option<String>,
    entries_text: Option<String>,
    updated_at: DateTime<Utc>,
    existing_hash: Option<String>,
    existing_model: Option<String>,
    existing_updated_at: Option<DateTime<Utc>>,
}

struct PendingNodeItem {
    node_id: Uuid,
    text: String,
    content_hash: String,
    updated_at: DateTime<Utc>,
}

#[derive(Default)]
struct PlanWork {
    embed: Vec<PendingNodeItem>,
    touch: Vec<(Uuid, DateTime<Utc>)>,
}

impl PlanWork {
    fn classify(
        &mut self,
        node_id: Uuid,
        text: String,
        updated_at: DateTime<Utc>,
        existing: (Option<&str>, Option<&str>, Option<DateTime<Utc>>),
        model: &str,
    ) {
        if text.is_empty() {
            return;
        }
        let content_hash = hash_text(&text);
        if existing.0 == Some(content_hash.as_str()) && existing.1 == Some(model) {
            if existing.2.is_some_and(|ts| ts < updated_at) {
                self.touch.push((node_id, updated_at));
            }
            return;
        }
        self.embed.push(PendingNodeItem {
            node_id,
            text,
            content_hash,
            updated_at,
        });
    }
}

pub(super) async fn index_plans_and_phases(state: &RetrievalState) -> Result<(), RetrievalError> {
    sqlx::query(
        "DELETE FROM plan_embeddings pe USING plan_nodes n \
          WHERE pe.node_id = n.id AND n.state = 'canceled'",
    )
    .execute(&state.pool)
    .await?;

    let model = &state.config.embedding_model;
    let work = collect_work(&state.pool, model, state.config.embedding_max_chars).await?;
    if !work.touch.is_empty() {
        let mut tx = state.pool.begin().await?;
        for (node_id, ts) in work.touch {
            sqlx::query(
                "UPDATE plan_embeddings SET updated_at = GREATEST(NOW(), $2) \
                  WHERE node_id = $1",
            )
            .bind(node_id)
            .bind(ts)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
    }
    if work.embed.is_empty() {
        return Ok(());
    }

    let batch_size = state
        .config
        .embedding_batch_size
        .clamp(1, EMBEDDING_HTTP_MAX_BATCH);
    let client = state.embedding_client();
    let mut last_error: Option<RetrievalError> = None;
    for chunk in work.embed.chunks(batch_size) {
        let inputs: Vec<String> = chunk.iter().map(|item| item.text.clone()).collect();
        state.yield_for_live_queries().await;
        let results = client.embed_batch_partial(&inputs).await?;
        let mut tx = state.pool.begin().await?;
        for (item, result) in chunk.iter().zip(results) {
            match result {
                Ok(vector) => upsert_embedding(&mut tx, item, model, &vector).await?,
                Err(err) => {
                    tracing::warn!(
                        node_id = %item.node_id, %err,
                        "skipping plan node embedding after client error"
                    );
                    last_error = Some(err);
                }
            }
        }
        tx.commit().await?;
    }
    if let Some(err) = last_error {
        return Err(err);
    }
    Ok(())
}

async fn collect_work(
    pool: &Pool,
    model: &str,
    max_chars: usize,
) -> Result<PlanWork, RetrievalError> {
    let nodes: Vec<NodeIndexRow> = sqlx::query_as(
        "SELECT n.id AS node_id, \
                p.title AS parent_title, \
                n.title, \
                n.body, \
                n.acceptance, \
                n.blocked_reason, \
                ent.entries_text, \
                GREATEST(n.updated_at, COALESCE(ent.entries_updated_at, n.updated_at)) AS updated_at, \
                pe.content_hash AS existing_hash, \
                pe.embedding_model AS existing_model, \
                pe.updated_at AS existing_updated_at \
           FROM plan_nodes n \
           LEFT JOIN plan_nodes p ON p.id = n.parent_id \
           LEFT JOIN plan_embeddings pe ON pe.node_id = n.id \
           LEFT JOIN LATERAL ( \
               SELECT string_agg(concat_ws(E'\n', e.text, e.rationale), E'\n' ORDER BY e.position, e.id) AS entries_text, \
                      MAX(e.updated_at) AS entries_updated_at \
                 FROM plan_entries e \
                WHERE e.node_id = n.id AND e.retired_at IS NULL \
           ) ent ON TRUE \
          WHERE n.state <> 'canceled' \
          ORDER BY GREATEST(n.updated_at, COALESCE(ent.entries_updated_at, n.updated_at)) DESC, n.id",
    )
    .fetch_all(pool)
    .await?;

    let mut work = PlanWork::default();
    for r in nodes {
        let ex = (
            r.existing_hash.as_deref(),
            r.existing_model.as_deref(),
            r.existing_updated_at,
        );
        work.classify(
            r.node_id,
            format_node_text(&r, max_chars),
            r.updated_at,
            ex,
            model,
        );
    }
    Ok(work)
}

async fn upsert_embedding(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    item: &PendingNodeItem,
    model: &str,
    vector: &[f32],
) -> Result<(), RetrievalError> {
    sqlx::query(
        "INSERT INTO plan_embeddings \
            (node_id, content_hash, embedding_model, embedding_vector, updated_at) \
         VALUES ($1, $2, $3, $4::vector, GREATEST(NOW(), $5)) \
         ON CONFLICT (node_id) DO UPDATE SET \
            content_hash = EXCLUDED.content_hash, \
            embedding_model = EXCLUDED.embedding_model, \
            embedding_vector = EXCLUDED.embedding_vector, \
            updated_at = EXCLUDED.updated_at",
    )
    .bind(item.node_id)
    .bind(&item.content_hash)
    .bind(model)
    .bind(vector_literal(vector))
    .bind(item.updated_at)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

fn format_node_text(row: &NodeIndexRow, max_chars: usize) -> String {
    let mut parts = Vec::new();
    if let Some(parent) = row.parent_title.as_deref() {
        let trimmed: String = parent.trim().chars().take(160).collect();
        if !trimmed.is_empty() {
            parts.push(format!("Parent: {trimmed}"));
        }
    }
    push_non_empty(&mut parts, &row.title);
    push_non_empty(&mut parts, &row.body);
    push_non_empty(&mut parts, &row.acceptance);
    if let Some(reason) = row.blocked_reason.as_deref() {
        push_non_empty(&mut parts, reason);
    }
    if let Some(entries) = row.entries_text.as_deref() {
        push_non_empty(&mut parts, entries);
    }
    parts.join("\n").chars().take(max_chars).collect()
}

fn push_non_empty(parts: &mut Vec<String>, raw: &str) {
    let trimmed = raw.trim();
    if !trimmed.is_empty() {
        parts.push(trimmed.to_string());
    }
}
