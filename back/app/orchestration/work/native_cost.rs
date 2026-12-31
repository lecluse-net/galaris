//! Work cost evidence comes from physical calls, never parent rollups.
use std::collections::{BTreeMap, HashSet};

use crate::app::inference::cost::{self, Call, summary};
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;

use super::native_read::Scope;

#[derive(sqlx::FromRow)]
struct CostRow {
    work_id: Uuid,
    duration_seconds: Option<f64>,
    restricted: bool,
    #[sqlx(flatten)]
    physical: cost::CostRow,
}

fn call(row: CostRow) -> Option<Call> {
    cost::call(row.physical)
}

pub(super) async fn report(
    db: &mut PgConnection,
    actor: Scope,
    id: Uuid,
) -> Result<Option<Value>, sqlx::Error> {
    let rows = sqlx::query_as::<_, CostRow>(
        concat!("WITH RECURSIVE lineage(id) AS (
            SELECT w.id FROM public.work w JOIN public.agents a ON a.id=w.agent_id AND a.deleted_at IS NULL
             WHERE w.id=$1 AND w.deleted_at IS NULL AND ($2 OR a.user_id=$3)
            UNION
            SELECT w.id FROM public.work w JOIN lineage l ON w.parent_id=l.id OR w.source_work_id=l.id
        ), visible AS (
            SELECT l.id FROM lineage l JOIN public.work w ON w.id=l.id
            LEFT JOIN public.agents a ON a.id=w.agent_id AND a.deleted_at IS NULL
            WHERE $2 OR a.user_id=$3
        ), measured AS (
            SELECT CASE WHEN count(DISTINCT attempt.work_id)=(SELECT count(*) FROM visible)
                         AND bool_and(attempt.finished_at IS NOT NULL AND attempt.finished_at>=attempt.started_at)
                        THEN sum(extract(epoch FROM attempt.finished_at-attempt.started_at))::float8
                   END AS duration_seconds
              FROM public.work_attempts attempt JOIN visible v ON v.id=attempt.work_id
        ), allowed AS (
            SELECT v.id, m.duration_seconds FROM visible v CROSS JOIN measured m
        )", include_str!("physical_costs.sql")))
        .bind(id).bind(actor.global).bind(actor.user).fetch_all(db).await?;
    if rows.is_empty() {
        return Ok(None);
    }
    let restricted = rows[0].restricted;
    let duration = rows[0].duration_seconds;
    let work_items = rows
        .iter()
        .map(|row| row.work_id)
        .collect::<HashSet<_>>()
        .len();
    let work_items_without_calls = rows.iter().filter(|row| row.physical.call_id.is_none()).count();
    let calls = rows.into_iter().filter_map(call).collect::<Vec<_>>();
    let mut groups = BTreeMap::<&str, Vec<&Call>>::new();
    for row in &calls {
        groups
            .entry(row.purpose.as_deref().unwrap_or("unknown"))
            .or_default()
            .push(row);
    }
    let by_purpose: BTreeMap<_, _> = groups
        .into_iter()
        .map(|(key, group)| (key, summary(&group)))
        .collect();
    let totals = summary(&calls.iter().collect::<Vec<_>>());
    let missing = work_items_without_calls > 0 || duration.is_none() || totals["inference_cost"].is_null();
    let estimated = calls.iter().any(|entry| entry.inference_quality == "estimated");
    Ok(Some(
        json!({"scope":"recorded_calls","work_uri":format!("galaris://work/{id}"),"work_items":work_items,
        "work_items_without_calls":work_items_without_calls,"restricted":restricted,"summary":totals,
        "duration_seconds":duration,"missing_evidence":missing,"estimated":estimated,
        "by_purpose":by_purpose,"verified_success":null,"cost_per_success":null}),
    ))
}

/// Both sets already have unique identities. Attempts must never multiply calls.
pub(super) async fn project_costs(
    db: &mut PgConnection,
    ids: &[Uuid],
) -> Result<Value, sqlx::Error> {
    let rows = sqlx::query_as::<_, CostRow>(concat!(
        "WITH lineage AS (SELECT unnest($1::uuid[]) AS id),
         allowed AS (SELECT id, NULL::float8 AS duration_seconds FROM lineage)",
        include_str!("physical_costs.sql")
    ))
    .bind(ids)
    .fetch_all(db)
    .await?;
    let mut missing = rows.iter().any(|row| row.physical.call_id.is_none());
    let mut estimated = false;
    let mut cost = 0.0;
    for entry in rows.into_iter().filter_map(call) {
        estimated |= entry.inference_quality == "estimated";
        missing |= entry.status == "running" || entry.inference_cost.is_none();
        cost += entry.inference_cost.unwrap_or_default();
    }
    Ok(
        json!({"inference_cost": (!missing).then_some(cost), "estimated":estimated,
              "missing_evidence":missing}),
    )
}
