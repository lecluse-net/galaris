//! Preview and hourly retention share the same bounded Process history policy.
//! Each durable consumer must have released its result before the batch limit.

use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    routing::get,
};
use serde::Serialize;
use sqlx::{FromRow, PgConnection};
use std::{collections::BTreeMap, time::Duration};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::core::{
    http::{ApiError, AppState},
    params,
    user::Actor,
};

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/processes/retention/preview", get(preview))
}

const POLICIES: [&str; 4] = [
    "PROCESS_RETENTION_RAW_SNAPSHOT_DAYS",
    "PROCESS_RETENTION_EVENTS_DAYS",
    "PROCESS_RETENTION_OUTPUT_DAYS",
    "PROCESS_RETENTION_RUN_DAYS",
];

#[derive(Default, FromRow, Serialize, Debug, PartialEq)]
struct Counts {
    raw_snapshot: i64,
    events: i64,
    output: i64,
    runs: i64,
}

async fn preview(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Counts>, ApiError> {
    let mut tx = state
        .pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .await?;
    let admin = &["PROCESS_ADMIN"];
    let (global, _) = super::run_access::Grants::require(&mut tx, &actor, &headers, admin)
        .await?
        .management();
    if !global {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Global Agent management is required",
        ));
    }
    let stored = params::stored_values_in(&mut *tx, &POLICIES).await?;
    let result = batch(&mut tx, policies(&stored)?).await?;
    tx.commit().await?;
    Ok(Json(result))
}

fn policies(stored: &BTreeMap<String, Option<String>>) -> Result<[i32; 4], ApiError> {
    let mut days = [0; 4];
    for (name, value) in POLICIES.into_iter().zip(&mut days) {
        *value =
            params::normalized_runtime_value(name, stored.get(name).and_then(Option::as_deref))
                .and_then(|s| s.parse().ok())
                .ok_or_else(ApiError::internal)?;
    }
    Ok(days)
}

async fn batch(db: &mut PgConnection, days: [i32; 4]) -> Result<Counts, ApiError> {
    evaluate(db, days, false, None).await
}

pub async fn serve(pool: sqlx::PgPool, shutdown: CancellationToken) {
    let mut timer = tokio::time::interval(Duration::from_secs(3600));
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => return,
            _ = timer.tick() => {}
        }
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => return,
            result = purge(&pool) => match result {
                Ok(counts) if counts != Counts::default() => tracing::info!(?counts,"Process retention completed"),
                Ok(_) => {}
                Err(_) => tracing::warn!("Process retention failed"),
            }
        }
    }
}

async fn purge(pool: &sqlx::PgPool) -> Result<Counts, ApiError> {
    let mut tx = pool.begin().await?;
    let stored = params::lock_stored_values(&mut tx, &POLICIES).await?;
    let counts = evaluate(&mut tx, policies(&stored)?, true, None).await?;
    tx.commit().await?;
    Ok(counts)
}

async fn evaluate(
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
    let selection = "WITH RECURSIVE protected AS (
            SELECT id,parent_id,source_work_id FROM public.work
            WHERE deleted_at IS NULL AND status NOT IN ('SUCCESS','ERROR')
            UNION
            SELECT w.id,w.parent_id,w.source_work_id
            FROM public.work w JOIN protected p
              ON w.id IN (p.parent_id,p.source_work_id)
              OR w.parent_id=p.id OR w.source_work_id=p.id
            WHERE w.deleted_at IS NULL
         ), batch AS MATERIALIZED (
            SELECT r.id,r.finished_at,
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
              AND NOT EXISTS (SELECT FROM protected p WHERE p.id=r.work_id)
              AND NOT EXISTS (
                 SELECT FROM public.conversation_process_links l WHERE l.process_run_id=r.id
                 AND l.notification_state NOT IN ('DELIVERED','SKIPPED')
              )
              AND NOT EXISTS (SELECT FROM public.process_runs child WHERE child.parent_run_id=r.id OR child.root_run_id=r.id)
              AND NOT EXISTS (SELECT FROM public.process_node_attempts a WHERE a.child_run_id=r.id)
              AND NOT EXISTS (SELECT FROM public.lab_process_cases c WHERE c.run_id=r.id)
              AND (clear_raw OR clear_output OR remove_run OR EXISTS (
                  SELECT FROM public.process_run_events e WHERE e.run_id=r.id AND e.created_at < $2
              ))
            ORDER BY r.finished_at,r.id LIMIT 100";
    // Lock the runs before counting events. A fresh snapshot then sees any
    // consumer or event that committed just before the FK exclusion lock.
    let locked;
    let scope = if apply {
        let claim = format!("{selection} FOR UPDATE OF r SKIP LOCKED) SELECT id FROM batch");
        locked = sqlx::query_scalar::<_, Uuid>(sqlx::AssertSqlSafe(claim.as_str()))
            .bind(raw)
            .bind(events)
            .bind(output)
            .bind(runs)
            .bind(cutoff(minimum))
            .bind(only)
            .fetch_all(&mut *db)
            .await?;
        if locked.is_empty() {
            return Ok(Counts::default());
        }
        Some(locked.as_slice())
    } else {
        only
    };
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
        "{selection}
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
        .bind(scope)
        .fetch_one(db)
        .await?)
}

#[cfg(all(test, galaris_server))]
#[path = "tests/retention/mod.rs"]
mod tests;
