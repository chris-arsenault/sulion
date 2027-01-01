use super::embeddings::{hash_text, EMBEDDING_HTTP_MAX_BATCH};
use super::*;

#[derive(sqlx::FromRow)]
struct PlanRow {
    plan_id: Uuid,
    title: String,
    summary: String,
    outcome: String,
    principles: Vec<String>,
    assumptions: Vec<String>,
    boundaries: Value,
    authoring: Option<Value>,
    updated_at: DateTime<Utc>,
    existing_hash: Option<String>,
    existing_model: Option<String>,
    existing_updated_at: Option<DateTime<Utc>>,
}

#[derive(sqlx::FromRow)]
struct PhaseRow {
    plan_id: Uuid,
    phase_id: Uuid,
    plan_title: String,
    phase_title: String,
    description: String,
    status_note: Option<String>,
    authored_phase: Option<Value>,
    updated_at: DateTime<Utc>,
    existing_hash: Option<String>,
    existing_model: Option<String>,
    existing_updated_at: Option<DateTime<Utc>>,
}

struct PendingPlanItem {
    plan_id: Uuid,
    phase_id: Option<Uuid>,
    text: String,
    content_hash: String,
    updated_at: DateTime<Utc>,
}

#[derive(Default)]
struct PlanWork {
    embed: Vec<PendingPlanItem>,
    touch: Vec<(Uuid, Option<Uuid>, DateTime<Utc>)>,
}

impl PlanWork {
    fn classify(
        &mut self,
        plan_id: Uuid,
        phase_id: Option<Uuid>,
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
                self.touch.push((plan_id, phase_id, updated_at));
            }
            return;
        }
        self.embed.push(PendingPlanItem {
            plan_id,
            phase_id,
            text,
            content_hash,
            updated_at,
        });
    }
}

pub(super) async fn index_plans_and_phases(state: &RetrievalState) -> Result<(), RetrievalError> {
    sqlx::query(
        "DELETE FROM plan_embeddings pe USING plan_phases ph \
          WHERE pe.phase_id = ph.id AND ph.retired_at IS NOT NULL",
    )
    .execute(&state.pool)
    .await?;

    let model = &state.config.embedding_model;
    let work = collect_work(&state.pool, model, state.config.embedding_max_chars).await?;
    if !work.touch.is_empty() {
        let mut tx = state.pool.begin().await?;
        for (plan_id, phase_id, ts) in work.touch {
            sqlx::query(
                "UPDATE plan_embeddings SET updated_at = GREATEST(NOW(), $3) \
                  WHERE plan_id = $1 AND phase_id IS NOT DISTINCT FROM $2",
            )
            .bind(plan_id)
            .bind(phase_id)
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
                        plan_id = %item.plan_id, phase_id = ?item.phase_id, %err,
                        "skipping plan/phase embedding after client error"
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
    let plans: Vec<PlanRow> = sqlx::query_as(
        "SELECT p.id AS plan_id, p.title, p.summary, p.outcome, p.principles, p.assumptions, \
                p.boundaries, p.authoring, p.updated_at, pe.content_hash AS existing_hash, \
                pe.embedding_model AS existing_model, pe.updated_at AS existing_updated_at \
           FROM plans p LEFT JOIN plan_embeddings pe ON pe.plan_id = p.id AND pe.phase_id IS NULL \
          ORDER BY p.updated_at DESC, p.id",
    )
    .fetch_all(pool)
    .await?;
    let phases: Vec<PhaseRow> = sqlx::query_as(
        "SELECT ph.plan_id, ph.id AS phase_id, p.title AS plan_title, ph.title AS phase_title, \
                ph.description, ph.status_note, p.authoring -> 'phases' -> (ph.id::TEXT) AS authored_phase, \
                GREATEST(ph.updated_at, p.updated_at) AS updated_at, pe.content_hash AS existing_hash, \
                pe.embedding_model AS existing_model, pe.updated_at AS existing_updated_at \
           FROM plan_phases ph JOIN plans p ON p.id = ph.plan_id \
           LEFT JOIN plan_embeddings pe ON pe.plan_id = ph.plan_id AND pe.phase_id = ph.id \
          WHERE ph.retired_at IS NULL \
          ORDER BY GREATEST(ph.updated_at, p.updated_at) DESC, ph.plan_id, ph.position",
    )
    .fetch_all(pool)
    .await?;

    let mut work = PlanWork::default();
    for r in plans {
        let ex = (
            r.existing_hash.as_deref(),
            r.existing_model.as_deref(),
            r.existing_updated_at,
        );
        work.classify(
            r.plan_id,
            None,
            format_plan_text(&r, max_chars),
            r.updated_at,
            ex,
            model,
        );
    }
    for r in phases {
        let ex = (
            r.existing_hash.as_deref(),
            r.existing_model.as_deref(),
            r.existing_updated_at,
        );
        let text = format_phase_text(&r, max_chars);
        work.classify(r.plan_id, Some(r.phase_id), text, r.updated_at, ex, model);
    }
    Ok(work)
}

async fn upsert_embedding(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    item: &PendingPlanItem,
    model: &str,
    vector: &[f32],
) -> Result<(), RetrievalError> {
    let conflict = if item.phase_id.is_some() {
        "(plan_id, phase_id) WHERE phase_id IS NOT NULL"
    } else {
        "(plan_id) WHERE phase_id IS NULL"
    };
    let sql = format!(
        "INSERT INTO plan_embeddings \
            (plan_id, phase_id, content_hash, embedding_model, embedding_vector, updated_at) \
         VALUES ($1, $2, $3, $4, $5::vector, GREATEST(NOW(), $6)) \
         ON CONFLICT {conflict} DO UPDATE SET \
            content_hash = EXCLUDED.content_hash, embedding_model = EXCLUDED.embedding_model, \
            embedding_vector = EXCLUDED.embedding_vector, updated_at = EXCLUDED.updated_at"
    );
    sqlx::query(&sql)
        .bind(item.plan_id)
        .bind(item.phase_id)
        .bind(&item.content_hash)
        .bind(model)
        .bind(vector_literal(vector))
        .bind(item.updated_at)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

fn format_plan_text(row: &PlanRow, max_chars: usize) -> String {
    let mut parts = Vec::new();
    for s in [&row.title, &row.summary, &row.outcome]
        .into_iter()
        .chain(&row.principles)
        .chain(&row.assumptions)
    {
        push_non_empty(&mut parts, s);
    }
    for b in row.boundaries.as_array().into_iter().flatten() {
        if let Some(t) = b.get("text").and_then(Value::as_str).or_else(|| b.as_str()) {
            push_non_empty(&mut parts, t);
        }
    }
    if let Some(authoring) = &row.authoring {
        if let Some(details) = authoring.get("technical_details").and_then(Value::as_str) {
            push_non_empty(&mut parts, details);
        }
        for entry in authoring
            .get("entries")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|e| !e.get("retired").and_then(Value::as_bool).unwrap_or(false))
        {
            for key in ["text", "rationale", "test", "evidence", "generalization"] {
                if let Some(v) = entry.get(key).and_then(Value::as_str) {
                    push_non_empty(&mut parts, v);
                }
            }
        }
    }
    parts.join("\n").chars().take(max_chars).collect()
}

fn format_phase_text(row: &PhaseRow, max_chars: usize) -> String {
    let mut parts = Vec::new();
    let plan_title: String = row.plan_title.trim().chars().take(160).collect();
    if !plan_title.is_empty() {
        parts.push(format!("Plan: {plan_title}"));
    }
    push_non_empty(&mut parts, &row.phase_title);
    push_non_empty(&mut parts, &row.description);
    if let Some(note) = row.status_note.as_deref() {
        push_non_empty(&mut parts, note);
    }
    if let Some(authored) = &row.authored_phase {
        for key in ["implementation", "acceptance"] {
            if let Some(v) = authored.get(key).and_then(Value::as_str) {
                push_non_empty(&mut parts, v);
            }
        }
    }
    parts.join("\n").chars().take(max_chars).collect()
}

fn push_non_empty(parts: &mut Vec<String>, raw: &str) {
    let trimmed = raw.trim();
    if !trimmed.is_empty() {
        parts.push(trimmed.to_string());
    }
}
