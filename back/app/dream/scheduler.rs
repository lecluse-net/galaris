//! Standalone Dream polling. A monitoring count request never authorizes execution.
//! Structure repairs and Process projections share one lease at a time.
use crate::{
    app::{voice, work},
    core::{http::ApiError, params, websocket},
};
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use std::time::Duration;
use tokio::sync::watch;
use tokio::time::{sleep, timeout};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

mod process;
mod publisher;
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

async fn recover(db: &mut PgConnection, attempts: i32) -> Result<(), sqlx::Error> {
    sqlx::query("WITH expired AS (
    SELECT id FROM public.dream_receipts WHERE mechanism_key=ANY($1) AND
      ((status='running' AND lease_expires_at<=statement_timestamp()) OR (status='retry' AND attempts>=$2))
    ORDER BY available_at,id LIMIT 100 FOR UPDATE SKIP LOCKED)
    UPDATE public.dream_receipts SET
      status=CASE WHEN attempts>=$2 THEN 'error' ELSE 'retry' END,
      available_at=statement_timestamp(),lease_token=NULL,lease_owner=NULL,lease_expires_at=NULL,
      updated_at=statement_timestamp(), last_error=CASE WHEN attempts>=$2
      THEN 'Dream attempt budget exhausted after lease recovery.'
      ELSE 'Recovered after an expired Dream lease.' END WHERE id IN (SELECT id FROM expired)")
    .bind(MECHANISMS.as_slice()).bind(attempts).execute(db).await?;
    Ok(())
}

async fn claim(
    db: &mut PgConnection,
    config: &Settings,
    process_first: bool,
) -> Result<Option<Claim>, sqlx::Error> {
    let token = Uuid::new_v4();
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
) -> Result<(), sqlx::Error> {
    let changed=sqlx::query("UPDATE public.dream_receipts SET
    status=CASE WHEN NOT $4 AND attempts>=$3 THEN 'error' ELSE 'retry' END,
    available_at=clock_timestamp()+CASE WHEN $4 THEN interval '0 seconds'
      ELSE make_interval(secs=>power(2::float8,least(attempts+4,9))) END,
    attempts=CASE WHEN $4 THEN greatest(0,attempts-1) ELSE attempts END,
    lease_token=NULL,lease_owner=NULL,lease_expires_at=NULL,updated_at=clock_timestamp(),
    last_error=CASE WHEN $4 THEN 'Dream operation interrupted.' ELSE 'Dream reconciliation failed.' END
    WHERE id=$1 AND lease_token=$2 AND status='running' AND lease_expires_at>clock_timestamp()")
    .bind(row.id).bind(row.lease_token).bind(attempts).bind(interrupted).execute(&mut *db).await?;
    if changed.rows_affected() == 1 {
        notify(db, row.id).await?;
    }
    Ok(())
}

async fn apply(tx: &mut Tx<'_>, row: &Claim) -> Result<bool, ApiError> {
    if !settings(tx).await?.enabled || !idle(tx).await? {
        return Ok(false);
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
        process::KEY => process::apply(tx, row).await?,
        KEY => {
            let id = row.identity().ok_or(sqlx::Error::RowNotFound)?;
            let count = super::structure::scheduled(tx, &row.subject_kind, id).await?;
            (count as i32, json!({"identity":id}))
        }
        _ => return Ok(false),
    };
    if voice::has_active_voice_calls(tx).await? {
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
    notify(tx, row.id).await?;
    Ok(true)
}

async fn select(
    tx: &mut Tx<'_>,
    config: &Settings,
    runtime: &watch::Sender<Snapshot>,
) -> Result<(Option<Claim>, Outcome), sqlx::Error> {
    if !sqlx::query_scalar::<_, bool>(
        "SELECT pg_try_advisory_xact_lock(hashtextextended('galaris:dream:scheduler',0))",
    )
    .fetch_one(&mut **tx)
    .await?
    {
        return Ok((None, Outcome::Busy));
    }
    recover(tx, config.attempts).await?;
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
       WHERE mechanism_key=ANY($1) AND status='running' AND lease_expires_at>statement_timestamp())",
    )
    .bind(MECHANISMS.as_slice())
    .fetch_one(&mut **tx)
    .await?
    {
        return Ok((None, Outcome::Busy));
    }
    let process_first = runtime.borrow().process_first();
    let row = claim(tx, config, process_first).await?;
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
) -> Result<(Duration, Outcome), sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL statement_timeout = '10s'")
        .execute(&mut *tx)
        .await?;
    let config = settings(&mut tx).await?;
    let (row, outcome) = tokio::select! {
        biased;
        _=shutdown.cancelled()=>return Ok((config.poll,Outcome::Busy)),
        result=timeout(config.timeout,select(&mut tx,&config,runtime))=> {
            match result {
                Ok(result)=>result?,
                Err(_)=>{
                    tracing::warn!("Dream selection exceeded the claim deadline");
                    return Ok((config.poll,Outcome::Failed("ClaimTimeout")));
                }
            }
        }
    };
    tx.commit().await?;
    if let Some(row) = row {
        runtime.send_modify(|s| s.applying(&row));
        let operation = async {
            let mut tx = pool.begin().await?;
            sqlx::query("SELECT set_config('statement_timeout',$1,true)")
                .bind(config.timeout.as_millis().to_string())
                .execute(&mut *tx)
                .await?;
            if !apply(&mut tx, &row).await? {
                return Ok::<_, ApiError>(false);
            }
            tx.commit().await?;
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
        settle(&mut tx, &row, config.attempts, failure.is_none()).await?;
        tx.commit().await?;
        return Ok((config.poll, failure.map_or(Outcome::Busy, Outcome::Failed)));
    }
    Ok((config.poll, outcome))
}

pub(crate) async fn serve(pool: PgPool, shutdown: CancellationToken) {
    let (runtime, observations) = watch::channel(Snapshot::starting());
    tokio::join!(
        publisher::run(&pool, observations),
        schedule(&pool, &shutdown, runtime)
    );
}

async fn schedule(pool: &PgPool, shutdown: &CancellationToken, runtime: watch::Sender<Snapshot>) {
    let mut empty_cycles = 0;
    while !shutdown.is_cancelled() {
        runtime.send_modify(Snapshot::begin);
        let (base, outcome) = match cycle(pool, shutdown, &runtime).await {
            Ok(result) => result,
            Err(_) => {
                tracing::warn!("Dream scheduler iteration failed");
                (Duration::from_secs(5), Outcome::Failed("DatabaseError"))
            }
        };
        let delay = if outcome == Outcome::Empty {
            let delay = (base * (1u32 << empty_cycles)).min(base.max(Duration::from_secs(15)));
            empty_cycles = (empty_cycles + 1).min(4);
            delay
        } else {
            empty_cycles = 0;
            base
        };
        runtime.send_modify(|s| s.finish(outcome, delay));
        tokio::select! {_=shutdown.cancelled()=>break,_=sleep(delay)=>{}}
    }
    runtime.send_modify(Snapshot::stop);
}
