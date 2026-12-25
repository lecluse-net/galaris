//! Autonomous reconciliation of traces outside the durable inference journal.
//! This worker never dispatches, retries, or takes over a provider call.
use crate::{app::realtime::notify_llm_call, core::params};
use sqlx::{PgConnection, PgPool};
use std::time::Duration;
use tokio::time::{MissedTickBehavior, interval, timeout};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[cfg(test)]
mod tests;

pub(crate) async fn serve(pool: PgPool, shutdown: CancellationToken) {
    let mut timer = interval(Duration::from_secs(60));
    timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            _=shutdown.cancelled()=>return,
            _=timer.tick()=>{}
        }
        tokio::select! {
            biased;
            _=shutdown.cancelled()=>return,
            result=timeout(Duration::from_secs(900),run(&pool))=>match result{
                Ok(Ok(0))=>{},
                Ok(Ok(count))=>tracing::warn!(count,"Closed abandoned LLM traces"),
                Ok(Err(_))=>tracing::warn!("LLM call reconciliation failed"),
                Err(_)=>tracing::warn!("LLM call reconciliation timed out"),
            }
        }
    }
}

async fn run(pool: &PgPool) -> Result<usize, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL statement_timeout = '900s'")
        .execute(&mut *tx)
        .await?;
    let closed = reconcile(&mut tx).await?;
    tx.commit().await?;
    Ok(closed.len())
}

// Share the grace period with recovery of legacy direct HTTP journals.
// An invalid timeout must not be interpreted as immediate expiration.
pub(super) async fn idle_limit(db: &mut PgConnection) -> Result<Option<i32>, sqlx::Error> {
    Ok(
        match params::stored_value_in(db, "WORK_ACTION_TIMEOUT_SECONDS").await? {
            None => Some(1800),
            Some(value) => value
                .parse::<i32>()
                .ok()
                .filter(|n| (30..=86400).contains(n)),
        }
        .map(|n| n + 300),
    )
}

async fn reconcile(db: &mut PgConnection) -> Result<Vec<Uuid>, sqlx::Error> {
    let idle = idle_limit(db).await?;
    let ids: Vec<Uuid> = sqlx::query_scalar(include_str!("call_reconciliation/candidates.sql"))
        .bind(idle)
        .fetch_all(&mut *db)
        .await?;
    let mut closed = Vec::new();
    if !ids.is_empty() {
        // Provider heartbeats do not lock the trace. Acquire their rows and
        // repeat the deadline check in a fresh snapshot after any renewal.
        sqlx::query(
            "SELECT call_id FROM public.llm_provider_permits
            WHERE call_id=ANY($1) ORDER BY call_id FOR UPDATE",
        )
        .bind(&ids)
        .execute(&mut *db)
        .await?;
        closed = sqlx::query_scalar(include_str!("call_reconciliation/close.sql"))
            .bind(idle)
            .bind(&ids)
            .fetch_all(&mut *db)
            .await?;
        for &id in &closed {
            notify_llm_call(db, id).await?;
        }
    }
    // A missed heartbeat alone never frees a running provider's capacity.
    sqlx::query("WITH released AS (
            DELETE FROM public.llm_provider_permits p USING public.llm_calls c
            WHERE c.id=p.call_id AND c.status<>'running' AND p.expires_at<=clock_timestamp()
            RETURNING p.provider_id
        ), queues AS (
            SELECT DISTINCT CASE WHEN p.catalog_code='openai-chatgpt' THEN '0' ELSE r.provider_id::text END AS key
            FROM released r LEFT JOIN public.llm_providers p ON p.id=r.provider_id
        ) SELECT pg_notify('llm_provider_capacity',key) FROM queues")
        .execute(db).await?;
    Ok(closed)
}
