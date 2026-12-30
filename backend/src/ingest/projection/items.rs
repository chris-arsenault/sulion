use std::collections::HashMap;

use anyhow::Context;
use chrono::{DateTime, Utc};
use sqlx::FromRow;
use uuid::Uuid;

use crate::db::Pool;
use crate::ingest::timeline::{self, TimelineAssistantItem, TimelineChunk, TimelineItem};

/// Keep the original event time on each item without rewriting existing projections.
/// A missing source event must not drop a visible item or move the page boundary.
#[derive(FromRow)]
struct ProjectedItemRow {
    turn_id: i64,
    byte_offset: i64,
    timestamp: Option<DateTime<Utc>>,
    #[sqlx(json)]
    body: TimelineChunk,
}

impl ProjectedItemRow {
    fn into_item(self) -> TimelineItem {
        TimelineItem {
            offset: self.byte_offset,
            timestamp: self.timestamp,
            chunk: self.body,
        }
    }
}

async fn load_item_rows(
    pool: &Pool,
    session: Uuid,
    turns: &[i64],
    after: i64,
    through: i64,
    limit: Option<i64>,
) -> anyhow::Result<Vec<ProjectedItemRow>> {
    sqlx::query_as(
        "SELECT i.turn_id, i.byte_offset, e.timestamp, i.body FROM timeline_items i \
         LEFT JOIN events e USING (session_uuid, byte_offset) \
         WHERE i.session_uuid = $1 AND i.turn_id = ANY($2) \
           AND i.byte_offset > $3 AND i.byte_offset <= $4 \
         ORDER BY i.turn_id, i.byte_offset LIMIT $5",
    )
    .bind(session)
    .bind(turns)
    .bind(after)
    .bind(through)
    .bind(limit)
    .fetch_all(pool)
    .await
    .context("load projected timeline items")
}

pub(super) async fn load_turn_items(
    pool: &Pool,
    session: Uuid,
    turn: i64,
    after: i64,
    through: i64,
    limit: Option<i64>,
) -> anyhow::Result<Vec<TimelineItem>> {
    let mut items: Vec<_> = load_item_rows(pool, session, &[turn], after, through, limit)
        .await?
        .into_iter()
        .map(ProjectedItemRow::into_item)
        .collect();
    restore_legacy_assistant_order(pool, session, items.iter_mut()).await?;
    Ok(items)
}

pub(super) async fn load_projected_items(
    pool: &Pool,
    session_uuid: Uuid,
    turn_ids: &[i64],
) -> anyhow::Result<HashMap<i64, Vec<TimelineItem>>> {
    if turn_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows = load_item_rows(pool, session_uuid, turn_ids, i64::MIN, i64::MAX, None).await?;
    let mut items: HashMap<i64, Vec<TimelineItem>> = HashMap::new();
    for row in rows {
        items.entry(row.turn_id).or_default().push(row.into_item());
    }
    restore_legacy_assistant_order(pool, session_uuid, items.values_mut().flatten()).await?;
    Ok(items)
}

/// Older projected items stored thinking separately. The original order only
/// needs a lookup when that event also contains text or calls.
async fn restore_legacy_assistant_order<'a>(
    pool: &Pool,
    session: Uuid,
    items: impl Iterator<Item = &'a mut TimelineItem>,
) -> anyhow::Result<()> {
    let legacy: Vec<_> = items
        .filter_map(|item| match &mut item.chunk {
            TimelineChunk::Assistant { items, thinking } if !thinking.is_empty() => {
                Some((item.offset, items, thinking))
            }
            _ => None,
        })
        .collect();
    let mut canonical = timeline::load_event_blocks(
        pool,
        session,
        legacy
            .iter()
            .filter(|(_, items, _)| !items.is_empty())
            .map(|(offset, _, _)| *offset),
    )
    .await
    .context("load canonical order for legacy thinking")?;
    for (offset, items, thinking) in legacy {
        if let Some(blocks) = canonical.remove(&offset) {
            *items = timeline::reduce::assistant_items(&blocks);
            thinking.clear();
        } else {
            items.splice(
                0..0,
                thinking
                    .drain(..)
                    .map(|text| TimelineAssistantItem::Thinking { text }),
            );
        }
    }
    Ok(())
}
