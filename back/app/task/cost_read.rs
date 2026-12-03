//! Recorded costs of an authorized Task and its causal descendants.

use std::collections::BTreeMap;

use galaris_database::{Error, PgConnection, Row, query};
use galaris_llm::cost_read::{CostSummary, TaskCostEvidence, task_costs};
use serde::Serialize;

use crate::recent_read::can_manage_all;

#[derive(Serialize)]
pub struct CostReport {
    scope: &'static str,
    task_uri: String,
    tasks: usize,
    tasks_without_calls: usize,
    restricted: bool,
    summary: CostSummary,
    by_purpose: BTreeMap<String, CostSummary>,
    verified_success: Option<bool>,
    cost_per_success: Option<f64>,
}

/// Validate the requested Task before traversing either lineage edge. Apply
/// the live scope to each discovered member, not the path used to reach it.
/// Historical descendants still contribute. The requested root itself must be
/// a readable, live Task, just as on its detail route.
pub async fn read(
    connection: &mut PgConnection,
    user_id: i32,
    effective_codes: &[String],
    task: &str,
) -> Result<Option<CostReport>, Error> {
    let rows = query(COST_LINEAGE)
        .bind(task)
        .bind(user_id)
        .bind(can_manage_all(effective_codes))
        .fetch_one(&mut *connection)
        .await?;
    let total: i64 = rows.try_get("tasks")?;
    if total == 0 {
        return Ok(None);
    }
    let ids: Vec<String> = rows.try_get("allowed")?;
    let TaskCostEvidence {
        tasks_with_calls,
        summary,
        by_purpose,
    } = task_costs(connection, &ids).await?;
    let tasks = ids.len();
    Ok(Some(CostReport {
        scope: "recorded_calls",
        task_uri: format!("galaris://task/{task}"),
        tasks,
        tasks_without_calls: tasks.saturating_sub(tasks_with_calls),
        restricted: u64::try_from(total).ok() != u64::try_from(tasks).ok(),
        summary,
        by_purpose,
        verified_success: None,
        cost_per_success: None,
    }))
}

// UNION deduplicates identity even when both edges reach a member or the
// historical graph contains a cycle. Never aggregate Task.cost rollups.
const COST_LINEAGE: &str = "
    WITH RECURSIVE managed AS MATERIALIZED (
        SELECT id FROM public.agents WHERE user_id = $2 AND deleted_at IS NULL
    ), lineage(id) AS (
        SELECT id FROM public.tasks
        WHERE id = $1::text::uuid AND deleted_at IS NULL AND agent_id IS NOT NULL
          AND ($3 OR agent_id IN (SELECT id FROM managed))
        UNION
        SELECT task.id FROM public.tasks AS task
        JOIN lineage ON task.parent_id = lineage.id OR task.source_task_id = lineage.id
    )
    SELECT count(*) AS tasks, coalesce(
        array_agg(task.id::text) FILTER (WHERE $3 OR task.agent_id IN (SELECT id FROM managed)),
        ARRAY[]::text[]
    ) AS allowed
    FROM lineage JOIN public.tasks AS task USING (id)";
