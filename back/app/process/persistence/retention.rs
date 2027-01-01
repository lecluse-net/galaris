use super::super::capabilities::{PROTECTED_WORK, PENDING_NOTIFICATIONS, LAB_RUNS, unavailable};
use crate::core::http::ApiError;
use serde::Serialize;
use sqlx::{FromRow, PgConnection};
use uuid::Uuid;
use chrono::{DateTime, Utc};
use std::collections::HashSet;

#[derive(Default, FromRow, Serialize, Debug, PartialEq)]
pub(crate) struct Counts {
    pub(crate) raw_snapshot: i64,
    pub(crate) events: i64,
    pub(crate) output: i64,
    pub(crate) runs: i64,
}


type Candidate = (Uuid, DateTime<Utc>, Option<Uuid>);

async fn protected(db: &mut PgConnection, page: &[Candidate]) -> Result<HashSet<Uuid>, sqlx::Error> {
    let ids: Vec<_> = page.iter().map(|row| row.0).collect();
    let work: Vec<_> = page.iter().filter_map(|row| row.2).collect();
    let mut held = HashSet::new();
    if !work.is_empty() {
        let active = PROTECTED_WORK.emit((&mut *db, work.as_slice())).await.map_err(unavailable)??;
        held.extend(page.iter().filter(|row| row.2.is_some_and(|id| active.contains(&id))).map(|row| row.0));
    }
    held.extend(PENDING_NOTIFICATIONS.emit((&mut *db, ids.as_slice())).await.map_err(unavailable)??);
    held.extend(LAB_RUNS.emit((&mut *db, ids.as_slice())).await.map_err(unavailable)??);
    Ok(held)
}

pub(crate) async fn evaluate(
    db: &mut PgConnection,
    days: [i32; 4],
    apply: bool,
    only: Option<&[Uuid]>,
) -> Result<Counts, ApiError> {
    let Some(minimum) = days.iter().copied().filter(|d| *d > 0).min() else {
        return Ok(Counts::default());
    };
    // A disabled policy has no cutoff. Use elapsed time to match UTC timedeltas
    // even when a session's local timezone crosses a daylight-saving boundary.
    let now = chrono::Utc::now();
    let cutoff = |n: i32| {
        (n > 0)
            .then(|| chrono::TimeDelta::try_days(i64::from(n)))
            .flatten()
            .and_then(|span| now.checked_sub_signed(span))
    };
    let [raw, events, output, runs] = days.map(cutoff);
    let selection = "            SELECT r.id,r.finished_at,r.work_id,
                flags.clear_raw,flags.clear_output,flags.remove_run
            FROM public.process_runs r CROSS JOIN LATERAL (
                SELECT r.finished_at < $1 AND r.raw_snapshot <> 'null'::jsonb AS clear_raw,
                       r.finished_at < $3 AND r.output <> 'null'::jsonb AS clear_output,
                       coalesce(r.finished_at < $4,false) AS remove_run
            ) flags
            WHERE ($6::uuid[] IS NULL OR r.id=ANY($6)) AND r.deleted_at IS NULL AND r.engine_code <> 'galaris'
              AND r.parent_run_id IS NULL AND r.status IN ('success','error','cancelled')
              AND r.finished_at < $5
              AND (r.await_work_id IS NULL OR r.await_resolved_at IS NOT NULL)
              AND NOT EXISTS (SELECT FROM public.process_runs child WHERE child.parent_run_id=r.id OR child.root_run_id=r.id)
              AND NOT EXISTS (SELECT FROM public.process_node_attempts a WHERE a.child_run_id=r.id)
              AND (clear_raw OR clear_output OR remove_run OR EXISTS (
                  SELECT FROM public.process_run_events e WHERE e.run_id=r.id AND e.created_at < $2
              ))
";
    let lock = if apply { "FOR UPDATE OF r SKIP LOCKED" } else { "" };
    let candidates = format!("WITH batch AS ({selection}
            AND ($7::timestamptz IS NULL OR (r.finished_at,r.id)>($7,$8))
            ORDER BY r.finished_at,r.id LIMIT $9 {lock})
        SELECT id,finished_at,work_id FROM batch ORDER BY finished_at,id");
    // A page full of protected runs must not starve older eligible history.
    // Take the run locks before asking consumers, so FK writers cannot attach
    // a new reference between their answers and the deletion.
    let mut selected = Vec::new();
    let mut cursor: Option<(DateTime<Utc>, Uuid)> = None;
    while selected.len() < 100 {
        let limit = 100 - selected.len();
        let page: Vec<Candidate> = sqlx::query_as(sqlx::AssertSqlSafe(candidates.as_str()))
            .bind(raw).bind(events).bind(output).bind(runs).bind(cutoff(minimum)).bind(only)
            .bind(cursor.map(|c| c.0)).bind(cursor.map(|c| c.1)).bind(limit as i64)
            .fetch_all(&mut *db).await?;
        let Some(last) = page.last() else { break; };
        cursor = Some((last.1, last.0));
        let held = protected(db, &page).await?;
        selected.extend(page.iter().map(|row| row.0).filter(|id| !held.contains(id)));
        if page.len() < limit { break; }
    }
    if selected.is_empty() {
        return Ok(Counts::default());
    }
    // When the whole run fits in this batch its events are removed by FK
    // cascade. Never update and delete the same tuple in two modifying CTEs.
    let effects = if apply {
        ", cleared AS (
            UPDATE public.process_runs r
            SET raw_snapshot=CASE WHEN t.clear_raw THEN 'null'::jsonb ELSE r.raw_snapshot END,
                output=CASE WHEN t.clear_output THEN 'null'::jsonb ELSE r.output END
            FROM targets t WHERE r.id=t.id AND NOT t.drop_run AND (t.clear_raw OR t.clear_output)
         ), expired AS (
            DELETE FROM public.process_run_events e USING targets t
            WHERE NOT t.drop_run AND e.run_id=t.id AND e.id=ANY(t.ids[1:500])
         ), removed AS (
            DELETE FROM public.process_runs r USING targets t WHERE r.id=t.id AND t.drop_run
         )"
    } else {
        ""
    };
    let query = format!(
        "WITH batch AS MATERIALIZED ({selection}
         ), sampled AS MATERIALIZED (
            SELECT b.*, ARRAY(SELECT e.id FROM public.process_run_events e
                WHERE e.run_id=b.id AND (b.remove_run OR e.created_at < $2)
                ORDER BY e.id LIMIT 501) AS ids FROM batch b
         ), targets AS MATERIALIZED (
            SELECT *,remove_run AND cardinality(ids)<=500 AS drop_run FROM sampled
         ) {effects}
         SELECT count(*) FILTER (WHERE clear_raw) AS raw_snapshot,
                coalesce(sum(least(cardinality(ids),500)),0)::bigint AS events,
                count(*) FILTER (WHERE clear_output) AS output,
                count(*) FILTER (WHERE drop_run) AS runs FROM targets"
    );
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(query.as_str()))
        .bind(raw)
        .bind(events)
        .bind(output)
        .bind(runs)
        .bind(cutoff(minimum))
        .bind(selected)
        .fetch_one(db)
        .await?)
}
