//! Consume only committed Work captures and interrupted acquisitions.
//! Never schedule a capture by scanning users' historical Work.
use super::*;
use crate::{app::memory::indexing, core::params::crypto::Encryption};
use chrono::{DateTime, Utc};
use sqlx::PgPool;
use std::{sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;

#[derive(sqlx::FromRow)]
struct Job {
    id: Uuid,
    kind: String,
    idempotency_key: String,
    payload: Value,
    locked_at: Option<DateTime<Utc>>,
}

pub(super) use crate::app::agent::lock_active_manager as owner;

async fn recover(pool: &PgPool) -> Result<(), sqlx::Error> {
    // One restart intent per agent, including installations that predate
    // consolidation jobs. Never replace another worker's current claim.
    sqlx::query("INSERT INTO public.memory_automation_jobs AS old (id,kind,idempotency_key,payload)
        SELECT gen_random_uuid(),'consolidate','consolidate:startup:'||c.agent_id,
          jsonb_build_object('agent_id',c.agent_id)
        FROM public.memory_candidates c JOIN public.agents a ON c.agent_id=a.id
        WHERE c.status='pending' AND c.deleted_at IS NULL AND a.deleted_at IS NULL
        GROUP BY c.agent_id ORDER BY c.agent_id
        ON CONFLICT(idempotency_key) DO UPDATE SET status='pending',available_at=clock_timestamp(),
          attempts=0,locked_at=NULL,last_error=NULL,updated_at=clock_timestamp(),payload=excluded.payload
        WHERE old.kind='consolidate' AND old.status IN ('success','error')")
        .execute(pool).await?;
    Ok(())
}

async fn claim(
    pool: &PgPool,
    max: i32,
    selected: Option<Uuid>,
) -> Result<Option<Job>, sqlx::Error> {
    // The first attempt is always allowed. Empty queues and first attempts use
    // one statement. A retry is only discovered here, never consumed until
    // the live budget has been checked and the row selected again under lock.
    let next = claim_in(pool, max, selected, true).await?;
    let Some(id) = next.as_ref().filter(|job| job.locked_at.is_none()).map(|job| job.id) else {
        return Ok(next);
    };
    drop(next);
    let mut tx = pool.begin().await?;
    let limit = indexing::attempt_limit(&mut tx).await?;
    let job = claim_in(&mut *tx, limit, Some(id), false).await?;
    tx.commit().await?;
    Ok(job)
}

async fn claim_in(
    db: impl sqlx::PgExecutor<'_>,
    max: i32,
    selected: Option<Uuid>,
    first_only: bool,
) -> Result<Option<Job>, sqlx::Error> {
    sqlx::query_as(
        "WITH candidate AS MATERIALIZED (
            SELECT id,kind,idempotency_key,payload FROM public.memory_automation_jobs
            WHERE kind IN ('work_capture','consolidate') AND ($1::uuid IS NULL OR id=$1)
            AND ((status='pending' AND available_at<=statement_timestamp())
              OR (status='running' AND (locked_at IS NULL OR updated_at<statement_timestamp()-interval '25 minutes')))
            ORDER BY available_at,created_at,id LIMIT 1 FOR UPDATE SKIP LOCKED
        ), claimed AS (
          UPDATE public.memory_automation_jobs j SET
          status=CASE WHEN attempts>=$2 THEN 'error' ELSE 'running' END,
          last_error=CASE WHEN attempts>=$2 THEN 'Memory automation attempts exhausted' END,
          locked_at=CASE WHEN attempts<$2 THEN clock_timestamp() END,
          attempts=attempts+(attempts<$2)::integer,updated_at=clock_timestamp()
          FROM candidate c WHERE j.id=c.id AND (NOT $3 OR j.attempts=0)
          RETURNING j.id,j.locked_at
        )
        SELECT c.*,j.locked_at FROM candidate c LEFT JOIN claimed j ON j.id=c.id")
        .bind(selected).bind(max).bind(first_only).fetch_optional(db).await
}

fn database(_: sqlx::Error) -> InferenceError {
    InferenceError::Storage
}

impl Job {
    async fn locked(&self, tx: &mut Tx<'_>) -> Result<bool, InferenceError> {
        sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM public.memory_automation_jobs
            WHERE id=$1 AND locked_at=$2 AND status='running' AND payload=$3 AND kind=$4
              AND idempotency_key=$5 FOR UPDATE)",
        )
        .bind(self.id)
        .bind(self.locked_at)
        .bind(&self.payload)
        .bind(&self.kind)
        .bind(&self.idempotency_key)
        .fetch_one(&mut **tx)
        .await
        .map_err(database)
    }

    async fn done(&self, tx: &mut Tx<'_>, payload: &Value) -> Result<(), InferenceError> {
        sqlx::query("UPDATE public.memory_automation_jobs SET status='success',locked_at=NULL,last_error=NULL,
            updated_at=clock_timestamp(),payload=$3 WHERE id=$1 AND locked_at=$2 AND status='running'")
            .bind(self.id).bind(self.locked_at).bind(payload).execute(&mut **tx).await.map_err(database)?;
        Ok(())
    }

    async fn run(
        &mut self,
        pool: &PgPool,
        key: Option<&Encryption>,
        shutdown: &CancellationToken,
    ) -> Result<(), InferenceError> {
        let agent = self.payload["agent_id"]
            .as_i64()
            .and_then(|n| i32::try_from(n).ok())
            .filter(|n| *n > 0)
            .ok_or(INVALID)?;
        let locked_at = self.locked_at.ok_or(INVALID)?;
        let mut original_owner = None;
        loop {
            let mut tx = pool.begin().await.map_err(database)?;
            sqlx::query("SELECT pg_advisory_xact_lock(38172,$1)")
                .bind(agent)
                .execute(&mut *tx)
                .await
                .map_err(database)?;
            if !self.locked(&mut tx).await? {
                return Ok(());
            }
            let manager = owner(&mut tx, agent).await.map_err(database)?;
            if self.kind == "consolidate" {
                if manager.is_some() {
                    consolidation::resolve(&mut tx, agent).await?;
                }
                self.done(&mut tx, &self.payload).await?;
                return tx.commit().await.map_err(database);
            }
            let work = self.payload["work_id"]
                .as_str()
                .and_then(|s| Uuid::parse_str(s).ok())
                .ok_or(INVALID)?;
            if self.idempotency_key != format!("work_capture:{work}") {
                return Err(INVALID);
            }
            let current = enqueue::eligible(&mut tx, work).await.map_err(database)?;
            let previous = capture::clean(&self.payload);
            let Some((requester, mut payload)) = manager.zip(current).filter(|(who, data)| {
                original_owner.is_none_or(|old| old == *who) && Some(data) == previous.as_ref()
            }) else {
                // A deleted Work, revoked consent or changed source cannot be
                // reconstructed from the old copy sitting in a queue.
                self.done(
                    &mut tx,
                    &json!({"work_id":work,"agent_id":agent,"skipped":true}),
                )
                .await?;
                return tx.commit().await.map_err(database);
            };
            if let Some(facts) = self.payload.get("atomic_facts") {
                payload["atomic_facts"] = facts.clone();
                capture::apply(&mut tx, work, agent, requester, &payload).await?;
                self.done(&mut tx, &payload).await?;
                return tx.commit().await.map_err(database);
            }
            // No pool connection or ownership lock spans provider I/O.
            tx.commit().await.map_err(database)?;
            original_owner = Some(requester);
            let facts = Box::pin(extraction::summarize(
                pool, key, work, agent, &payload, shutdown, self.id, locked_at, requester,
            ))
            .await?;
            payload["atomic_facts"] = capture::checkpoint(agent, &payload, facts)?;
            let mut tx = pool.begin().await.map_err(database)?;
            if !self.locked(&mut tx).await? {
                return Ok(());
            }
            if owner(&mut tx, agent).await.map_err(database)? != Some(requester)
                || enqueue::eligible(&mut tx, work).await.map_err(database)? != previous
            {
                self.done(
                    &mut tx,
                    &json!({"work_id":work,"agent_id":agent,"skipped":true}),
                )
                .await?;
                return tx.commit().await.map_err(database);
            }
            // Commit the typed extraction independently. Recovery can now
            // finish every graph write without a second paid request.
            sqlx::query(
                "UPDATE public.memory_automation_jobs SET payload=$2,updated_at=clock_timestamp()
                WHERE id=$1",
            )
            .bind(self.id)
            .bind(&payload)
            .execute(&mut *tx)
            .await
            .map_err(database)?;
            tx.commit().await.map_err(database)?;
            self.payload = payload;
        }
    }
}

// locked_at is the generation token authenticated by the private inference.
// Refresh the liveness timestamp independently of model output, including
// while waiting for a model slot. A replaced owner cannot renew this claim.
async fn renew(pool: &PgPool, id: Uuid, token: DateTime<Utc>) -> Result<bool, sqlx::Error> {
    Ok(sqlx::query("UPDATE public.memory_automation_jobs SET updated_at=clock_timestamp()
        WHERE id=$1 AND locked_at=$2 AND kind IN ('work_capture','consolidate') AND status='running'")
        .bind(id).bind(token).execute(pool).await?.rows_affected() == 1)
}

async fn maintain(pool: &PgPool, id: Uuid, token: DateTime<Utc>) {
    loop {
        tokio::time::sleep(Duration::from_secs(60)).await;
        match renew(pool, id, token).await {
            Ok(true) => {}
            Ok(false) => return,
            Err(_) => tracing::warn!(job=%id, "Memory acquisition lease refresh unavailable"),
        }
    }
}

pub(super) async fn tick(
    pool: &PgPool,
    key: Option<&Encryption>,
    shutdown: &CancellationToken,
    selected: Option<Uuid>,
) -> Result<Duration, sqlx::Error> {
    let (idle, max) = indexing::automation_limits(pool).await?;
    let Some(mut job) = claim(pool, max, selected).await? else {
        return Ok(idle);
    };
    let Some(token) = job.locked_at else {
        return Ok(Duration::ZERO);
    };
    let cancelled = shutdown.child_token();
    let result = {
        let id = job.id;
        let mut run = Box::pin(job.run(pool, key, &cancelled));
        tokio::select! {
            result = &mut run => result,
            _ = maintain(pool, id, token) => {
                cancelled.cancel();
                run.await
            }
        }
    };
    if result.is_err() {
        let stopping = shutdown.is_cancelled();
        let mut tx = pool.begin().await?;
        let max = if stopping { max } else { indexing::attempt_limit(&mut tx).await? };
        sqlx::query("UPDATE public.memory_automation_jobs SET
            status=CASE WHEN attempts>=$3 AND NOT $4 THEN 'error' ELSE 'pending' END,
            attempts=attempts-$4::integer,locked_at=NULL,last_error='Memory acquisition could not be completed',
            available_at=clock_timestamp()+interval '1 second'*power(2,least(attempts,8)),updated_at=clock_timestamp()
            WHERE id=$1 AND status='running' AND locked_at=$2")
            .bind(job.id).bind(job.locked_at).bind(max).bind(stopping).execute(&mut *tx).await?;
        tx.commit().await?;
        if !stopping {
            tracing::warn!(job=%job.id,"Memory acquisition deferred or failed");
        }
    }
    Ok(Duration::ZERO)
}

pub(crate) async fn serve(pool: PgPool, key: Option<Arc<Encryption>>, shutdown: CancellationToken) {
    let mut clock = crate::app::signals::MEMORY_CAPTURE.clock(Duration::from_secs(5));
    clock.tick().await;
    let mut startup = true;
    while !shutdown.is_cancelled() {
        let turn = async {
            if startup {
                recover(&pool).await?;
                startup = false;
            }
            tick(&pool, key.as_deref(), &shutdown, None).await
        };
        let result = turn.await;
        let sleep = async {
            match result {
                Ok(poll) => super::super::indexing::wait_for_jobs(
                    &pool, &mut clock, &["work_capture", "consolidate"], poll,
                ).await,
                Err(_) => {
                    tracing::warn!("Memory acquisition queue unavailable");
                    tokio::time::sleep(Duration::from_secs(5)).await;
                }
            }
        };
        tokio::select! { _ = shutdown.cancelled() => return, _ = sleep => {} }
    }
}

#[cfg(test)]
#[path = "../tests/acquisition/worker/mod.rs"]
mod tests;
