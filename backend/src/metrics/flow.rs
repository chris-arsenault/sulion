//! Agile flow for the unified Plan Tree — WIP, blocked, throughput, cycle time,
//! cumulative flow, and per-root burndown — replayed from the append-only
//! `plan_events` history on leaf `plan_nodes` and weighted by optional node size.
//!
//! Everything here reads *leaf* nodes (nodes with no non-canceled children).
//! Container nodes roll up from their subtree, so counting both containers and
//! leaves would measure the same work twice. Burndown rolls each tree into one
//! line per open root node so newly discovered child tasks show up as rising
//! scope rather than a separate chart.

use std::collections::HashMap;

use chrono::{DateTime, Datelike, NaiveDate, TimeZone, Utc};
use serde::Serialize;
use uuid::Uuid;

use crate::db::Pool;

use super::DAILY_WINDOW_DAYS;

#[derive(Debug, Clone, Serialize)]
pub struct FlowMetrics {
    /// Leaf nodes currently in_progress or blocked (unweighted count).
    pub wip: i64,
    /// Leaf nodes currently blocked (unweighted count).
    pub blocked: i64,
    /// Completed weight per ISO week (Monday start), oldest first.
    pub throughput_weeks: Vec<ThroughputWeek>,
    /// Median hours from first in_progress to done, last 30 days.
    pub cycle_time_hours_p50: Option<f64>,
    pub cfd: Vec<CfdDay>,
    pub burndowns: Vec<PlanBurndown>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ThroughputWeek {
    pub week_start: NaiveDate,
    pub completed_weight: i64,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct CfdDay {
    pub day: NaiveDate,
    pub pending: i64,
    pub in_progress: i64,
    pub blocked: i64,
    pub completed: i64,
    pub skipped: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct PlanBurndown {
    pub plan_id: Uuid,
    pub repo: String,
    pub title: String,
    pub total_weight: i64,
    pub days: Vec<BurndownDay>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BurndownDay {
    pub day: NaiveDate,
    /// Weight not yet done/canceled as of end of day.
    pub remaining_weight: i64,
    /// Total non-canceled scope as of end of day — a rising line is scope creep.
    pub total_weight: i64,
}

pub(super) fn size_weight(size: Option<&str>) -> i64 {
    match size {
        Some("m") => 2,
        Some("l") => 3,
        _ => 1,
    }
}

#[derive(sqlx::FromRow)]
struct FlowNode {
    id: Uuid,
    repo_name: String,
    root_id: Uuid,
    depth: i32,
    kind: String,
    title: String,
    state: String,
    size: Option<String>,
    created_at: DateTime<Utc>,
    started_at: Option<DateTime<Utc>>,
    completed_at: Option<DateTime<Utc>>,
    is_leaf: bool,
}

#[derive(sqlx::FromRow)]
struct FlowEvent {
    node_id: Uuid,
    from_state: Option<String>,
    to_state: Option<String>,
    created_at: DateTime<Utc>,
}

/// State of a leaf node as of `at`, replayed from its transition history.
fn state_at(transitions: &[(DateTime<Utc>, String)], at: DateTime<Utc>) -> Option<&str> {
    let mut state: Option<&str> = None;
    for (ts, next) in transitions {
        if *ts > at {
            break;
        }
        state = Some(next.as_str());
    }
    state
}

pub(super) async fn flow_metrics(pool: &Pool) -> anyhow::Result<FlowMetrics> {
    let nodes: Vec<FlowNode> = sqlx::query_as(
        "WITH RECURSIVE full_tree AS ( \
             SELECT n.id, n.repo_name, n.parent_id, n.id AS root_id, 0 AS depth, \
                    n.kind, n.title, n.state, n.size, n.created_at, n.started_at, \
                    n.completed_at, n.updated_at, ARRAY[n.id] AS path \
               FROM visible_plan_nodes('personal') n \
              WHERE n.parent_id IS NULL \
             UNION ALL \
             SELECT c.id, c.repo_name, c.parent_id, t.root_id, t.depth + 1, \
                    c.kind, c.title, c.state, c.size, c.created_at, c.started_at, \
                    c.completed_at, c.updated_at, t.path || c.id \
               FROM visible_plan_nodes('personal') c \
               JOIN full_tree t ON c.parent_id = t.id \
              WHERE t.state <> 'canceled' \
                AND NOT (c.id = ANY(t.path)) \
         ), \
         recent_roots AS ( \
             SELECT root_id, MAX(updated_at) AS touched \
               FROM full_tree \
              GROUP BY root_id \
             HAVING bool_or(depth = 0 AND state NOT IN ('done', 'canceled')) \
                 OR MAX(updated_at) >= NOW() - INTERVAL '30 days' \
              ORDER BY touched DESC \
              LIMIT 100 \
         ) \
         SELECT t.id, t.repo_name, t.root_id, t.depth, t.kind, t.title, t.state, t.size, \
                t.created_at, t.started_at, t.completed_at, \
                NOT EXISTS ( \
                    SELECT 1 FROM plan_nodes c \
                     WHERE c.parent_id = t.id AND c.state <> 'canceled' \
                ) AS is_leaf \
           FROM full_tree t \
           JOIN recent_roots r ON r.root_id = t.root_id \
          ORDER BY t.depth, t.created_at",
    )
    .fetch_all(pool)
    .await?;

    if nodes.is_empty() {
        return Ok(FlowMetrics {
            wip: 0,
            blocked: 0,
            throughput_weeks: Vec::new(),
            cycle_time_hours_p50: None,
            cfd: Vec::new(),
            burndowns: Vec::new(),
        });
    }

    let leaves: Vec<&FlowNode> = nodes
        .iter()
        .filter(|node| node.is_leaf && node.kind == "task")
        .collect();
    let leaf_ids: Vec<Uuid> = leaves.iter().map(|node| node.id).collect();
    let events: Vec<FlowEvent> = if leaf_ids.is_empty() {
        Vec::new()
    } else {
        sqlx::query_as(
            "SELECT node_id, from_state, to_state, created_at \
               FROM plan_events \
              WHERE node_id = ANY($1) AND to_state IS NOT NULL \
              ORDER BY created_at, id",
        )
        .bind(&leaf_ids)
        .fetch_all(pool)
        .await?
    };

    let transitions = node_transitions(&leaves, &events);
    let now = Utc::now();
    let days = daily_window(now);
    let completion = completion_stats(&leaves, now);

    Ok(FlowMetrics {
        wip: leaves
            .iter()
            .filter(|node| matches!(node.state.as_str(), "in_progress" | "blocked"))
            .count() as i64,
        blocked: leaves.iter().filter(|node| node.state == "blocked").count() as i64,
        throughput_weeks: completion.throughput_weeks,
        cycle_time_hours_p50: completion.cycle_time_hours_p50,
        cfd: cumulative_flow(&leaves, &transitions, &days, now),
        burndowns: root_burndowns(&nodes, &leaves, &transitions, &days, now),
    })
}

/// State history per leaf node: seeded at creation, followed by every recorded
/// state-bearing event in order.
fn node_transitions(
    leaves: &[&FlowNode],
    events: &[FlowEvent],
) -> HashMap<Uuid, Vec<(DateTime<Utc>, String)>> {
    let mut events_by_node: HashMap<Uuid, Vec<&FlowEvent>> = HashMap::new();
    for event in events {
        if event.to_state.is_some() {
            events_by_node.entry(event.node_id).or_default().push(event);
        }
    }

    let mut transitions: HashMap<Uuid, Vec<(DateTime<Utc>, String)>> =
        HashMap::with_capacity(leaves.len());
    for node in leaves {
        let mut history = Vec::new();
        match events_by_node.get(&node.id) {
            Some(node_events) if !node_events.is_empty() => {
                let first = node_events[0];
                if first.created_at > node.created_at {
                    let initial = first
                        .from_state
                        .clone()
                        .unwrap_or_else(|| "draft".to_string());
                    history.push((node.created_at, initial));
                }
                for event in node_events {
                    if let Some(to_state) = &event.to_state {
                        history.push((event.created_at, to_state.clone()));
                    }
                }
            }
            _ => {
                history.push((node.created_at, node.state.clone()));
            }
        }
        transitions.insert(node.id, history);
    }
    transitions
}

fn daily_window(now: DateTime<Utc>) -> Vec<NaiveDate> {
    let today = now.date_naive();
    (0..DAILY_WINDOW_DAYS)
        .rev()
        .filter_map(|back| today.checked_sub_days(chrono::Days::new(back as u64)))
        .collect()
}

/// End of `day`, clamped to now so the current day reflects only elapsed time.
fn day_end(day: NaiveDate, now: DateTime<Utc>) -> DateTime<Utc> {
    let next = day.checked_add_days(chrono::Days::new(1)).unwrap_or(day);
    Utc.from_utc_datetime(&next.and_hms_opt(0, 0, 0).unwrap_or_default())
        .min(now)
}

/// Cumulative flow across tracked leaf nodes, mapped to the CFD bands.
fn cumulative_flow(
    leaves: &[&FlowNode],
    transitions: &HashMap<Uuid, Vec<(DateTime<Utc>, String)>>,
    days: &[NaiveDate],
    now: DateTime<Utc>,
) -> Vec<CfdDay> {
    days.iter()
        .map(|&day| {
            let at = day_end(day, now);
            let mut bucket = CfdDay {
                day,
                ..CfdDay::default()
            };
            for node in leaves {
                let weight = size_weight(node.size.as_deref());
                let Some(state) = transitions
                    .get(&node.id)
                    .and_then(|history| state_at(history, at))
                else {
                    continue;
                };
                match state {
                    "draft" | "ready" => bucket.pending += weight,
                    "in_progress" => bucket.in_progress += weight,
                    "blocked" => bucket.blocked += weight,
                    "done" => bucket.completed += weight,
                    "canceled" => bucket.skipped += weight,
                    _ => {}
                }
            }
            bucket
        })
        .collect()
}

/// Remaining weight over time, one line per open root node.
fn root_burndowns(
    nodes: &[FlowNode],
    leaves: &[&FlowNode],
    transitions: &HashMap<Uuid, Vec<(DateTime<Utc>, String)>>,
    days: &[NaiveDate],
    now: DateTime<Utc>,
) -> Vec<PlanBurndown> {
    let mut leaves_by_root: HashMap<Uuid, Vec<&FlowNode>> = HashMap::new();
    for &leaf in leaves {
        leaves_by_root.entry(leaf.root_id).or_default().push(leaf);
    }

    let mut burndowns = Vec::new();
    for root in nodes
        .iter()
        .filter(|node| node.depth == 0 && !matches!(node.state.as_str(), "done" | "canceled"))
    {
        let Some(root_leaves) = leaves_by_root.get(&root.id) else {
            continue;
        };
        if root_leaves.is_empty() {
            continue;
        }
        let total_weight: i64 = root_leaves
            .iter()
            .filter(|node| {
                transitions
                    .get(&node.id)
                    .and_then(|history| state_at(history, now))
                    != Some("canceled")
            })
            .map(|node| size_weight(node.size.as_deref()))
            .sum();
        let series = days
            .iter()
            .map(|&day| {
                let at = day_end(day, now);
                let mut total = 0i64;
                let mut done = 0i64;
                for node in root_leaves {
                    if node.created_at > at {
                        continue;
                    }
                    let state = transitions
                        .get(&node.id)
                        .and_then(|history| state_at(history, at));
                    if state == Some("canceled") {
                        continue;
                    }
                    let weight = size_weight(node.size.as_deref());
                    total += weight;
                    if state == Some("done") {
                        done += weight;
                    }
                }
                BurndownDay {
                    day,
                    remaining_weight: total - done,
                    total_weight: total,
                }
            })
            .collect();
        burndowns.push(PlanBurndown {
            plan_id: root.id,
            repo: root.repo_name.clone(),
            title: root.title.clone(),
            total_weight,
            days: series,
        });
    }
    burndowns
}

struct CompletionStats {
    throughput_weeks: Vec<ThroughputWeek>,
    cycle_time_hours_p50: Option<f64>,
}

/// Weekly completed weight over the last four weeks, and median cycle time over
/// the last thirty days.
fn completion_stats(leaves: &[&FlowNode], now: DateTime<Utc>) -> CompletionStats {
    let mut throughput: HashMap<NaiveDate, i64> = HashMap::new();
    let four_weeks_ago = now - chrono::Duration::days(28);
    for node in leaves {
        let Some(completed_at) = node.completed_at else {
            continue;
        };
        if node.state != "done" || completed_at < four_weeks_ago {
            continue;
        }
        let day = completed_at.date_naive();
        let week_start = day
            .checked_sub_days(chrono::Days::new(
                day.weekday().num_days_from_monday() as u64
            ))
            .unwrap_or(day);
        *throughput.entry(week_start).or_default() += size_weight(node.size.as_deref());
    }
    let mut throughput_weeks: Vec<ThroughputWeek> = throughput
        .into_iter()
        .map(|(week_start, completed_weight)| ThroughputWeek {
            week_start,
            completed_weight,
        })
        .collect();
    throughput_weeks.sort_by_key(|week| week.week_start);

    let mut cycle_hours: Vec<f64> = leaves
        .iter()
        .filter(|node| node.state == "done")
        .filter_map(|node| {
            let started = node.started_at?;
            let completed = node.completed_at?;
            if completed < now - chrono::Duration::days(30) {
                return None;
            }
            Some((completed - started).num_minutes() as f64 / 60.0)
        })
        .collect();
    cycle_hours.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let cycle_time_hours_p50 =
        (!cycle_hours.is_empty()).then(|| cycle_hours[cycle_hours.len() / 2]);

    CompletionStats {
        throughput_weeks,
        cycle_time_hours_p50,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size_weights_default_to_one() {
        assert_eq!(size_weight(None), 1);
        assert_eq!(size_weight(Some("s")), 1);
        assert_eq!(size_weight(Some("m")), 2);
        assert_eq!(size_weight(Some("l")), 3);
    }

    #[test]
    fn state_replay_honours_ordering() {
        let base = Utc::now();
        let history = vec![
            (base, "ready".to_string()),
            (base + chrono::Duration::hours(1), "in_progress".to_string()),
            (base + chrono::Duration::hours(5), "done".to_string()),
        ];
        assert_eq!(state_at(&history, base - chrono::Duration::hours(1)), None);
        assert_eq!(
            state_at(&history, base + chrono::Duration::hours(2)),
            Some("in_progress")
        );
        assert_eq!(
            state_at(&history, base + chrono::Duration::hours(6)),
            Some("done")
        );
    }
}
