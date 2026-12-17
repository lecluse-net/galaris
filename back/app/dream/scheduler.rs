//! Standalone Dream polling. A monitoring count request never authorizes execution.
//! Deliveries, structure repairs, Process projections and directory pages share one slot.
use crate::{
    app::{file_share::FileTraversal, voice, work},
    core::{events::Fact, http::ApiError, params, params::crypto::Encryption, websocket},
};
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use std::time::Duration;
use tokio::sync::watch;
use tokio::time::{sleep, timeout};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

mod directory;
mod process;
mod publisher;
use super::events::{Batch, Engine, queue};
use publisher::{Outcome, Snapshot};

#[cfg(test)]
mod tests;

type Tx<'a> = Transaction<'a, Postgres>;
const KEY: &str = "memory.document_structure";
const MECHANISMS: [&str; 2] = [KEY, process::KEY];

struct Settings {
    enabled: bool,
    attempts: i32,
    lease: i32,
    timeout: Duration,
    poll: Duration,
}

async fn settings(tx: &mut Tx<'_>) -> Result<Settings, sqlx::Error> {
    let values = params::lock_stored_values(
        tx,
        &[
            "DREAM_ENABLED",
            "DREAM_MAX_ATTEMPTS",
            "DREAM_LEASE_SECONDS",
            "DREAM_CLAIM_TIMEOUT_SECONDS",
            "DREAM_POLL_SECONDS",
        ],
    )
    .await?;
    let read = |name| {
        params::normalized_runtime_value(name, values.get(name).and_then(|v| v.as_deref()))
            .unwrap_or_default()
    };
    let lease: i32 = read("DREAM_LEASE_SECONDS").parse().unwrap_or(600);
    let limit: f64 = read("DREAM_CLAIM_TIMEOUT_SECONDS").parse().unwrap_or(300.);
    Ok(Settings {
        enabled: read("DREAM_ENABLED") == "true",
        attempts: read("DREAM_MAX_ATTEMPTS").parse().unwrap_or(5),
        lease,
        timeout: Duration::from_secs_f64(limit.min(f64::from((lease - 60).max(5)))),
        poll: Duration::from_secs_f64(read("DREAM_POLL_SECONDS").parse().unwrap_or(1.)),
    })
}

async fn idle(db: &mut PgConnection) -> Result<bool, sqlx::Error> {
    Ok(!voice::has_active_voice_calls(db).await? && !work::has_active_work(db).await?)
}

#[derive(sqlx::FromRow)]
struct Claim {
    id: Uuid,
    lease_token: Uuid,
    mechanism_key: String,
    subject_kind: String,
    subject_id: String,
    prepared_payload: Option<Value>,
    #[sqlx(skip)]
    delivery: Option<queue::Delivery>,
    #[sqlx(skip)]
    directory: Option<FileTraversal>,
}

impl Claim {
    fn identity(&self) -> Option<Uuid> {
        let mut parts = self.subject_id.split(':');
        if !matches!(self.subject_kind.as_str(), "document" | "folder")
            || parts.next()? != self.subject_kind
        {
            return None;
        }
        let id = Uuid::parse_str(parts.next()?).ok()?;
        if let Some(payload) = &self.prepared_payload
            && payload["_dream_stage"] != "evidence"
            && Uuid::parse_str(payload["identity"].as_str()?).ok()? != id
        {
            return None;
        }
        Some(id)
    }
}

async fn recover(db: &mut PgConnection, attempts: i32, batch: &mut Batch) -> Result<(), sqlx::Error> {
    queue::recover(db, attempts).await?;
    let recovered: Vec<(Uuid, Option<Uuid>, bool)> = sqlx::query_as("WITH expired AS (
    SELECT id,lease_token FROM public.dream_receipts WHERE (mechanism_key=ANY($1) OR
      (mechanism_key='memory.file_catalogue' AND subject_kind='file_directory')) AND
      ((status='running' AND lease_expires_at<=statement_timestamp()) OR (status='retry' AND attempts>=$2))
    ORDER BY available_at,id LIMIT 100 FOR UPDATE SKIP LOCKED)
    UPDATE public.dream_receipts AS receipt SET
      status=CASE WHEN attempts>=$2 THEN 'error' ELSE 'retry' END,
      available_at=statement_timestamp(),lease_token=NULL,lease_owner=NULL,lease_expires_at=NULL,
      updated_at=statement_timestamp(), last_error=CASE WHEN attempts>=$2
      THEN 'Dream attempt budget exhausted after lease recovery.'
      ELSE 'Recovered after an expired Dream lease.' END
      FROM expired WHERE receipt.id=expired.id
      RETURNING receipt.id,expired.lease_token,receipt.status='error'")
    .bind(MECHANISMS.as_slice()).bind(attempts).fetch_all(&mut *db).await?;
    for (id, token, failed) in recovered {
        if let Some(token) = token {
            batch.run_fact(Fact::DreamRunLeaseExpired, token, id);
            if !failed {
                batch.run_fact(Fact::DreamRunRecovered, token, id);
            }
        }
        if failed {
            batch.run_fact(Fact::DreamRunFailed, id, id);
        }
    }
    directory::retire(db).await
}

async fn claim(
    db: &mut PgConnection,
    config: &Settings,
    process_first: bool,
) -> Result<Option<Claim>, sqlx::Error> {
    let token = Uuid::new_v4();
    // Both legacy maintenance scans run at background priority. They only
    // discover new subjects once the explicit queue has no ready delivery.
    if let Some(delivery) = queue::claim(db, token, config.lease).await? {
        let id = delivery.id;
        return Ok(Some(Claim {
            id,
            lease_token: token,
            mechanism_key: queue::KEY.into(),
            subject_kind: "delivery".into(),
            subject_id: id.to_string(),
            prepared_payload: None,
            delivery: Some(delivery),
            directory: None,
        }));
    }
    let retry = sqlx::query_as::<_, Claim>(
        "UPDATE public.dream_receipts SET
     status='running',attempts=attempts+1,lease_token=$2,lease_owner='rust:dream',
     lease_expires_at=clock_timestamp()+make_interval(secs=>$3::integer),
     updated_at=clock_timestamp(),last_error=NULL
     WHERE id=(SELECT id FROM public.dream_receipts WHERE mechanism_key=ANY($1)
      AND status='retry' AND attempts<$4 AND available_at<=statement_timestamp()
      ORDER BY available_at,created_at,id LIMIT 1 FOR UPDATE SKIP LOCKED)
     RETURNING id,lease_token,mechanism_key,subject_kind,subject_id,prepared_payload",
    )
    .bind(MECHANISMS.as_slice())
    .bind(token)
    .bind(config.lease)
    .bind(config.attempts)
    .fetch_optional(&mut *db)
    .await?;
    if retry.is_some() {
        return Ok(retry);
    }
    if process_first && let Some(row) = process::claim(db, token, config.lease).await? {
        return Ok(Some(row));
    }
    for (kind, table, stamp, filter) in [
        (
            "document",
            "memory_items",
            "lock_version",
            "AND m.node_kind='document'",
        ),
        ("folder", "document_tags", "updated_at", ""),
    ] {
        // Match PostgreSQL concat in the Python selector, including nullable folder timestamps.
        let identity = format!(
            "concat('{kind}:',m.id,':',m.{stamp},':',to_char(statement_timestamp() AT TIME ZONE 'UTC','YYYY-MM-DD'))"
        );
        let sql=format!("WITH candidate AS (
      SELECT m.id,{identity} AS subject FROM public.{table} m
      WHERE m.deleted_at IS NULL {filter}
        AND NOT EXISTS(SELECT FROM public.dream_receipts r WHERE r.mechanism_key=$1 AND r.subject_id={identity})
      ORDER BY m.id LIMIT 1 FOR UPDATE OF m SKIP LOCKED)
      INSERT INTO public.dream_receipts
       (id,mechanism_key,subject_kind,subject_id,attempts,lease_token,lease_owner,lease_expires_at,prepared_payload)
      SELECT gen_random_uuid(),$1,'{kind}',subject,1,$2,'rust:dream',
        clock_timestamp()+make_interval(secs=>$3::integer),jsonb_build_object('identity',id)
      FROM candidate ON CONFLICT DO NOTHING
      RETURNING id,lease_token,mechanism_key,subject_kind,subject_id,prepared_payload");
        if let Some(row) = sqlx::query_as::<_, Claim>(&sql)
            .bind(KEY)
            .bind(token)
            .bind(config.lease)
            .fetch_optional(&mut *db)
            .await?
        {
            return Ok(Some(row));
        }
    }
    if process_first {
        Ok(None)
    } else {
        process::claim(db, token, config.lease).await
    }
}

async fn notify(db: &mut PgConnection, id: Uuid) -> Result<(), sqlx::Error> {
    websocket::notify(
        db,
        "dream.update",
        Some("DreamRoom:monitoring"),
        json!({"scope":"receipt","id":id}),
    )
    .await
}

async fn settle(
    db: &mut PgConnection,
    row: &Claim,
    attempts: i32,
    interrupted: bool,
    batch: &mut Batch,
) -> Result<(), sqlx::Error> {
    if row.mechanism_key == queue::KEY {
        return queue::settle(db, row.id, row.lease_token, attempts, interrupted).await;
    }
    let changed=sqlx::query_as::<_, (i32,chrono::DateTime<chrono::Utc>,bool)>("UPDATE public.dream_receipts SET
    status=CASE WHEN NOT $4 AND attempts>=$3 THEN 'error' ELSE 'retry' END,
    available_at=clock_timestamp()+CASE WHEN $4 THEN interval '0 seconds'
      ELSE make_interval(secs=>power(2::float8,least(attempts+4,9))) END,
    attempts=CASE WHEN $4 THEN greatest(0,attempts-1) ELSE attempts END,
    lease_token=NULL,lease_owner=NULL,lease_expires_at=NULL,updated_at=clock_timestamp(),
    last_error=CASE WHEN $4 THEN 'Dream operation interrupted.' ELSE 'Dream reconciliation failed.' END
    WHERE id=$1 AND lease_token=$2 AND status='running' AND lease_expires_at>clock_timestamp()
    RETURNING attempts,available_at,status='error'")
    .bind(row.id).bind(row.lease_token).bind(attempts).bind(interrupted).fetch_optional(&mut *db).await?;
    if let Some((count, available, exhausted)) = changed {
        if let Some(run) = &row.directory {
            run.defer(db, batch, count, available, exhausted).await?;
        }
        if exhausted {
            batch.run_fact(Fact::DreamRunFailed, row.id, row.id);
        } else if !interrupted {
            batch.run_fact(Fact::DreamRunRetryScheduled, row.lease_token, row.id);
        }
        notify(db, row.id).await?;
    }
    Ok(())
}

async fn apply(
    tx: &mut Tx<'_>,
    row: &Claim,
    key: Option<&Encryption>,
    batch: &mut Batch,
) -> Result<bool, ApiError> {
    if !settings(tx).await?.enabled || !idle(tx).await? {
        return Ok(false);
    }
    if let Some(delivery) = &row.delivery {
        return queue::apply(tx, delivery, row.lease_token, key, batch).await;
    }
    let owned:Option<Uuid>=sqlx::query_scalar("SELECT id FROM public.dream_receipts
     WHERE id=$1 AND lease_token=$2 AND status='running' AND lease_expires_at>clock_timestamp()
      AND mechanism_key=$3 AND subject_kind=$4 AND subject_id=$5 AND prepared_payload IS NOT DISTINCT FROM $6
     FOR UPDATE").bind(row.id).bind(row.lease_token).bind(&row.mechanism_key).bind(&row.subject_kind)
     .bind(&row.subject_id).bind(&row.prepared_payload).fetch_optional(&mut **tx).await?;
    if owned.is_none() {
        return Ok(false);
    }
    let (count, payload) = match row.mechanism_key.as_str() {
        directory::KEY => {
            let run = row.directory.as_ref().ok_or(sqlx::Error::RowNotFound)?;
            let count = Box::pin(run.apply(tx, batch, row.id)).await?;
            (
                count,
                json!({"discovery":{"identity":row.subject_id,"run_id":run.id}}),
            )
        }
        process::KEY => process::apply(tx, row).await?,
        KEY => {
            let id = row.identity().ok_or(sqlx::Error::RowNotFound)?;
            let count = super::structure::scheduled(tx, &row.subject_kind, id).await?;
            (count as i32, json!({"identity":id}))
        }
        _ => return Ok(false),
    };
    if voice::has_active_voice_calls(tx).await?
        || (row.directory.is_some() && work::has_active_work(tx).await?)
    {
        return Ok(false);
    }
    let result = sqlx::query(
        "UPDATE public.dream_receipts SET status='success',result_count=$3,
     prepared_payload=$4,lease_token=NULL,lease_owner=NULL,lease_expires_at=NULL,
     updated_at=clock_timestamp(),last_error=NULL
     WHERE id=$1 AND lease_token=$2 AND status='running' AND lease_expires_at>clock_timestamp()",
    )
    .bind(row.id)
    .bind(row.lease_token)
    .bind(count)
    .bind(payload)
    .execute(&mut **tx)
    .await?;
    if result.rows_affected() != 1 {
        return Ok(false);
    }
    batch.run_fact(Fact::DreamRunApplied, row.id, row.id);
    batch.run_fact(Fact::DreamRunSucceeded, row.id, row.id);
    notify(tx, row.id).await?;
    Ok(true)
}

async fn select(
    tx: &mut Tx<'_>,
    config: &Settings,
    runtime: &watch::Sender<Snapshot>,
    batch: &mut Batch,
) -> Result<(Option<Claim>, Outcome), sqlx::Error> {
    if !sqlx::query_scalar::<_, bool>(
        "SELECT pg_try_advisory_xact_lock(hashtextextended('galaris:dream:scheduler',0))",
    )
    .fetch_one(&mut **tx)
    .await?
    {
        return Ok((None, Outcome::Busy));
    }
    recover(tx, config.attempts, batch).await?;
    if !config.enabled {
        return Ok((None, Outcome::Disabled));
    }
    if voice::has_active_voice_calls(tx).await? {
        return Ok((None, Outcome::Voice));
    }
    if work::has_active_work(tx).await? {
        return Ok((None, Outcome::Work));
    }
    runtime.send_modify(Snapshot::claiming);
    if sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM public.dream_receipts
       WHERE (mechanism_key=ANY($1) OR (mechanism_key='memory.file_catalogue' AND subject_kind='file_directory'))
         AND status='running' AND lease_expires_at>statement_timestamp())
       OR EXISTS(SELECT FROM dream_event_deliveries
       WHERE status='running' AND lease_expires_at>statement_timestamp())",
    )
    .bind(MECHANISMS.as_slice())
    .fetch_one(&mut **tx)
    .await?
    {
        return Ok((None, Outcome::Busy));
    }
    let process_first = runtime.borrow().process_first();
    let row = match claim(tx, config, process_first).await? {
        Some(row) => Some(row),
        None => directory::claim(tx, config, batch).await?,
    };
    // Delivering a rule must never produce a fresh run for that same rule.
    if let Some(claim) = &row && claim.delivery.is_none() {
        batch.run_fact(Fact::DreamRunClaimed, claim.lease_token, claim.id);
    }
    let result = if row.is_none() {
        Outcome::Empty
    } else {
        Outcome::Complete
    };
    Ok((row, result))
}

async fn cycle(
    pool: &PgPool,
    shutdown: &CancellationToken,
    runtime: &watch::Sender<Snapshot>,
    events: &Engine,
    empty_cycles: u32,
    key: Option<&Encryption>,
) -> Result<(Duration, Outcome), sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL statement_timeout = '10s'")
        .execute(&mut *tx)
        .await?;
    let config = settings(&mut tx).await?;
    let batch = || Batch::new(Some(axum::Extension(events.clone())));
    let mut admission = batch();
    let (row, outcome) = tokio::select! {
        biased;
        _=shutdown.cancelled()=>return Ok((config.poll,Outcome::Busy)),
        result=timeout(config.timeout,select(&mut tx,&config,runtime,&mut admission))=> {
            match result {
                Ok(result)=>result?,
                Err(_)=>{
                    tracing::warn!("Dream selection exceeded the claim deadline");
                    return Ok((config.poll,Outcome::Failed("ClaimTimeout")));
                }
            }
        }
    };
    let mut delay = config.poll;
    if outcome == Outcome::Empty {
        delay = (delay * (1u32 << empty_cycles)).min(delay.max(Duration::from_secs(15)));
        if let Some(remaining) = queue::next_retry(&mut tx, delay).await? {
            delay = delay.min(remaining);
        }
    }
    admission.commit_worker(tx).await?;
    match outcome {
        Outcome::Empty | Outcome::Complete => events.observe_slot(Some(true)),
        Outcome::Disabled | Outcome::Voice | Outcome::Work => events.observe_slot(Some(false)),
        Outcome::Busy | Outcome::Failed(_) => {}
    }
    if let Some(mut row) = row {
        if row.delivery.as_ref().is_some_and(|d| d.retry_due) {
            events.retry_due();
        }
        runtime.send_modify(|s| s.applying(&row));
        let operation = async {
            if let Some(delivery) = &mut row.delivery {
                delivery.prepare(pool).await?;
            } else if !batch().start_run(pool, row.id, row.lease_token).await? {
                return Ok::<_, ApiError>(false);
            }
            if let Some(run) = &mut row.directory {
                Box::pin(run.prepare(pool, key)).await?;
            }
            let mut tx = pool.begin().await?;
            sqlx::query("SELECT set_config('statement_timeout',$1,true)")
                .bind(config.timeout.as_millis().to_string())
                .execute(&mut *tx)
                .await?;
            let mut effects = batch();
            if !apply(&mut tx, &row, key, &mut effects).await? {
                return Ok::<_, ApiError>(false);
            }
            effects.commit_worker(tx).await?;
            Ok(true)
        };
        let failure = tokio::select! {
          biased;
          _=shutdown.cancelled()=>None,
          result=timeout(config.timeout,operation)=> match result {
            Ok(Ok(true))=>return Ok((config.poll,Outcome::Complete)),
            Ok(Ok(false))=>None,
            Ok(Err(_))=>Some("ApplicationError"),
            Err(_)=>Some("ClaimTimeout"),
          }
        };
        let mut tx = pool.begin().await?;
        sqlx::query("SET LOCAL statement_timeout = '5s'")
            .execute(&mut *tx)
            .await?;
        let mut retry = batch();
        settle(
            &mut tx,
            &row,
            config.attempts,
            failure.is_none(),
            &mut retry,
        )
        .await?;
        retry.commit_worker(tx).await?;
        return Ok((config.poll, failure.map_or(Outcome::Busy, Outcome::Failed)));
    }
    Ok((delay, outcome))
}

pub(crate) async fn serve(
    pool: PgPool,
    shutdown: CancellationToken,
    events: Engine,
    key: Option<std::sync::Arc<Encryption>>,
) {
    let (runtime, observations) = watch::channel(Snapshot::starting());
    tokio::join!(
        publisher::run(&pool, observations),
        schedule(&pool, &shutdown, runtime, &events, key.as_deref())
    );
}

async fn schedule(
    pool: &PgPool,
    shutdown: &CancellationToken,
    runtime: watch::Sender<Snapshot>,
    events: &Engine,
    key: Option<&Encryption>,
) {
    let mut empty_cycles = 0;
    while !shutdown.is_cancelled() {
        runtime.send_modify(Snapshot::begin);
        let (delay, outcome) =
            match cycle(pool, shutdown, &runtime, events, empty_cycles, key).await {
                Ok(result) => result,
                Err(_) => {
                    tracing::warn!("Dream scheduler iteration failed");
                    (Duration::from_secs(5), Outcome::Failed("DatabaseError"))
                }
            };
        if outcome == Outcome::Empty {
            empty_cycles = (empty_cycles + 1).min(4);
        } else {
            empty_cycles = 0;
        }
        runtime.send_modify(|s| s.finish(outcome, delay));
        // A new admission can end an idle wait. It must not bypass the
        // configured pause after an operation or the backoff after an error.
        tokio::select! {
            _ = shutdown.cancelled() => break,
            _ = sleep(delay) => {},
            _ = events.notified(), if !matches!(outcome, Outcome::Complete | Outcome::Failed(_)) => empty_cycles = 0,
        }
    }
    events.observe_slot(None);
    runtime.send_modify(Snapshot::stop);
}
