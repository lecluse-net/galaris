//! Observe submitted n8n executions and recover terminal Work waits. Neither
//! path starts executions. A lost observation can be read again after restart.
use std::time::Duration;

use futures_util::{StreamExt, stream};
use sqlx::PgPool;
use uuid::Uuid;

use super::SCOPE;
use crate::{
    app::process::{external_callback as callback, external_refresh as refresh, metrics},
    bridge::n8n,
    core::{
        http::{ApiError, AppState},
        params,
    },
};

const WAIT: &str = "r.status IN ('success','error','cancelled')
                     AND r.await_work_id IS NOT NULL AND r.await_resolved_at IS NULL";

async fn resolve(pool: &PgPool, id: Uuid) -> Result<(), ApiError> {
    let mut tx = pool.begin().await?;
    if sqlx::query_scalar::<_, Uuid>(&format!(
        "SELECT id FROM public.process_runs r WHERE r.id=$1 AND {SCOPE} AND {WAIT}
         FOR UPDATE SKIP LOCKED"
    ))
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    .is_some()
    {
        callback::resolve(&mut tx, id).await?;
    }
    tx.commit().await?;
    Ok(())
}

async fn recover(pool: &PgPool) -> Result<(), ApiError> {
    let ids = sqlx::query_scalar::<_, Uuid>(&format!(
        "SELECT id FROM public.process_runs r WHERE {SCOPE} AND {WAIT}
         ORDER BY finished_at,id LIMIT 100"
    ))
    .fetch_all(pool)
    .await?;
    for id in ids {
        if let Err(error) = resolve(pool, id).await {
            tracing::warn!(run_id=%id,status=%error.status(),"External Process Work recovery failed");
        }
    }
    Ok(())
}

async fn due(pool: &PgPool, stale: u64) -> Result<Vec<(Uuid, String)>, ApiError> {
    Ok(sqlx::query_as(&format!(
        "SELECT r.id,r.xmin::text FROM public.process_runs r
         WHERE {SCOPE} AND r.status IN ('running','waiting','unknown','cancelling')
           AND nullif(r.engine_run_id,'') IS NOT NULL
           AND NOT (r.status='waiting' AND coalesce(r.engine_metadata#>>'{{input_preparation,status}}','')
                    IN ('collecting','ready'))
           AND extract(epoch FROM statement_timestamp()-coalesce(r.updated_at,r.created_at)) >= $1::float8
           AND CASE WHEN pg_input_is_valid(r.engine_metadata->>'next_refresh_at','timestamp with time zone')
                    THEN (r.engine_metadata->>'next_refresh_at')::timestamptz <= statement_timestamp()
                    ELSE true END
         ORDER BY coalesce(r.updated_at,r.created_at),r.id LIMIT 4"
    )).bind(stale as f64).fetch_all(pool).await?)
}

async fn poll(state: &AppState, id: Uuid, version: String) -> Result<(), ApiError> {
    let mut tx = state.pool.begin().await?;
    let Some(run) = refresh::load_for_poll(&mut tx, id).await? else {
        return Ok(());
    };
    if run.version != version {
        return Ok(());
    }
    tx.commit().await?;
    let observed = refresh::observe(&run, state).await?;

    let mut tx = state.pool.begin().await?;
    let current = refresh::load_for_poll(&mut tx, id).await?;
    // A concurrent callback, cancellation or credentials change wins.
    if current.as_ref() != Some(&run) {
        return Ok(());
    }
    let failure = match observed {
        Ok(snapshot) => {
            refresh::apply(&mut tx, id, snapshot, "engine.refresh").await?;
            callback::reconcile(&mut tx, state.encryption.as_deref(), id).await?;
            None
        }
        Err((code, retryable)) => {
            refresh::failed(&mut tx, &run, code, retryable).await?;
            Some(code)
        }
    };
    let (status, pending): (String, bool) = sqlx::query_as(&format!(
        "SELECT status,({WAIT}) FROM public.process_runs r WHERE id=$1"
    ))
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    callback::notify(&mut tx, id, &status).await?;
    tx.commit().await?;
    if let Some(code) = failure {
        metrics::refresh_failure(n8n::SERVICE_CODE, code);
    }
    // A Work lease must not roll back an already observed terminal result.
    if pending {
        resolve(&state.pool, id).await?;
    }
    Ok(())
}

async fn tick(state: &AppState, stale: u64) -> Result<(), ApiError> {
    recover(&state.pool).await?;
    let ids = due(&state.pool, stale).await?;
    stream::iter(ids)
        .for_each_concurrent(4, |(id, version)| async move {
            if let Err(error) = poll(state, id, version).await {
                tracing::warn!(run_id=%id,status=%error.status(),"External Process refresh failed");
            }
        })
        .await;
    Ok(())
}

async fn cycle(state: &AppState) -> Result<u64, ApiError> {
    const STALE: &str = "PROCESS_REFRESH_STALENESS_SECONDS";
    const TIMEOUT: &str = "PROCESS_REFRESH_TIMEOUT_SECONDS";
    let values = params::stored_values_in(&state.pool, &[STALE, TIMEOUT]).await?;
    let setting = |name: &str| {
        params::normalized_runtime_value(name, values.get(name).and_then(Option::as_deref))
    };
    let stale = setting(STALE)
        .and_then(|value| value.parse().ok())
        .ok_or_else(ApiError::internal)?;
    let budget = setting(TIMEOUT)
        .and_then(|value| value.parse::<f64>().ok())
        .and_then(|seconds| Duration::try_from_secs_f64(seconds + 60.).ok())
        .ok_or_else(ApiError::internal)?;
    tokio::time::timeout(budget, tick(state, stale))
        .await
        .map_err(|_| ApiError::internal())??;
    Ok(stale.clamp(1, 10))
}

pub(super) async fn serve(state: &AppState) {
    let mut timer = crate::app::signals::MONITOR.clock(Duration::from_secs(1));
    loop {
        tokio::select! {
            biased;
            _ = state.shutdown.cancelled() => return,
            _ = async {
                timer.tick().await;
                let seconds = match cycle(state).await {
                    Ok(seconds) => seconds,
                    Err(error) => {
                        tracing::warn!(status=%error.status(),"External Process monitor failed");
                        timer.retry();
                        return;
                    }
                };
                match sqlx::query_scalar::<_, bool>(&format!(
                    "SELECT EXISTS(SELECT FROM public.process_runs r WHERE {SCOPE} AND
                        (({WAIT}) OR (r.status IN ('running','waiting','unknown','cancelling')
                         AND nullif(r.engine_run_id,'') IS NOT NULL)))"
                )).fetch_one(&state.pool).await {
                    Ok(false) => {}
                    Ok(true) => timer.after(Duration::from_secs(seconds)),
                    Err(error) => {
                        tracing::warn!(%error, "Could not read the external Process backlog");
                        timer.retry();
                    }
                }
            } => {}
        }
    }
}

#[cfg(test)]
pub(in crate::app::process) mod tests {
    use super::*;
    use crate::app::process::external_callback::tests::leased_wait;
    use std::sync::atomic::{AtomicUsize, Ordering};

    pub(in crate::app::process) async fn verify_unrelated(state: &AppState, id: Uuid) {
        let version: String = sqlx::query_scalar(
            "UPDATE public.process_runs SET
               launch_snapshot=launch_snapshot||jsonb_build_object('external_dispatch_runtime','rust'),
               updated_at='epoch' WHERE id=$1 RETURNING xmin::text"
        ).bind(id).fetch_one(&state.pool).await.unwrap();
        poll(state, id, version).await.unwrap();
        assert!(sqlx::query_scalar::<_, bool>(
            "SELECT status='unknown' AND output->>'answer'='42' AND raw_snapshot->>'opaque'='true'
               AND engine_metadata->>'last_refresh_error_code'='invalid_response'
               AND NOT EXISTS (SELECT FROM public.process_run_events
                   WHERE run_id=$1 AND event_type='engine.refresh')
             FROM public.process_runs WHERE id=$1"
        ).bind(id).fetch_one(&state.pool).await.unwrap());
    }

    pub(in crate::app::process) async fn verify(state: &AppState, id: Uuid, calls: &AtomicUsize) {
        let pool = &state.pool;
        let child = leased_wait(pool, id).await.unwrap();
        // The integration database can also contain other tests' running
        // executions. Never send their references to this test's provider.
        let candidate = |stale| async move {
            due(pool, stale)
                .await
                .unwrap()
                .into_iter()
                .find_map(|(run, version)| (run == id).then_some(version))
        };
        assert!(candidate(0).await.is_none(), "skip unmarked runs");
        sqlx::query(
            "UPDATE public.process_runs SET
            launch_snapshot=launch_snapshot||jsonb_build_object('external_dispatch_runtime','rust'),
            engine_metadata=jsonb_build_object('next_refresh_at',now()+interval '1 day')
            WHERE id=$1",
        )
        .bind(id)
        .execute(pool)
        .await
        .unwrap();
        assert!(candidate(0).await.is_none(), "respect backoff");
        sqlx::query(
            "UPDATE public.process_runs SET
            engine_metadata=jsonb_build_object('next_refresh_at','broken'),status='unknown',
            updated_at=now() WHERE id=$1",
        )
        .bind(id)
        .execute(pool)
        .await
        .unwrap();
        assert!(candidate(3600).await.is_none(), "skip fresh runs");
        sqlx::query("UPDATE public.process_runs SET updated_at='epoch' WHERE id=$1")
            .bind(id)
            .execute(pool)
            .await
            .unwrap();
        let superseded = candidate(0).await.unwrap();
        sqlx::query("UPDATE public.process_runs SET status='running' WHERE id=$1")
            .bind(id)
            .execute(pool)
            .await
            .unwrap();
        poll(state, id, superseded).await.unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 0, "skip superseded candidate");
        let version = candidate(0).await.unwrap();
        assert!(
            poll(state, id, version).await.is_err(),
            "Work lease interrupts resolution"
        );
        assert!(
            sqlx::query_scalar::<_, bool>(
                "SELECT status='success' AND output->>'total'='42' AND await_resolved_at IS NULL
             FROM public.process_runs WHERE id=$1"
            )
            .bind(id)
            .fetch_one(pool)
            .await
            .unwrap()
        );
        sqlx::query("UPDATE public.work SET lease_token=NULL WHERE id=$1")
            .bind(child)
            .execute(pool)
            .await
            .unwrap();
        for _ in 0..2 {
            recover(pool).await.unwrap();
            assert!(candidate(0).await.is_none());
        }
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "never poll again after terminal commit"
        );
        assert!(
            sqlx::query_scalar::<_, bool>(
                "SELECT r.await_resolved_at IS NOT NULL AND c.status='SUCCESS' AND NOT c.paused
                    AND NOT p.paused AND p.data->>'collab_rounds'='1'
                    AND (SELECT count(*) FROM public.process_run_events
                         WHERE run_id=r.id AND event_type='engine.refresh')=1
             FROM public.process_runs r JOIN public.work c ON c.id=r.await_work_id
             JOIN public.work p ON p.id=c.parent_id WHERE r.id=$1"
            )
            .bind(id)
            .fetch_one(pool)
            .await
            .unwrap()
        );
    }
}
