//! Standalone Dream polling. A monitoring count request never authorizes execution.
//! Only the deterministic structure mechanism is owned by this selector.
use crate::{
    app::{voice, work},
    core::{http::ApiError, params, websocket},
};
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use std::time::Duration;
use tokio::time::{sleep, timeout};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[cfg(test)]
mod tests;

type Tx<'a> = Transaction<'a, Postgres>;
const KEY: &str = "memory.document_structure";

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
    SELECT id FROM public.dream_receipts WHERE mechanism_key=$1 AND
      ((status='running' AND lease_expires_at<=statement_timestamp()) OR (status='retry' AND attempts>=$2))
    ORDER BY available_at,id LIMIT 100 FOR UPDATE SKIP LOCKED)
    UPDATE public.dream_receipts SET
      status=CASE WHEN attempts>=$2 THEN 'error' ELSE 'retry' END,
      available_at=statement_timestamp(),lease_token=NULL,lease_owner=NULL,lease_expires_at=NULL,
      updated_at=statement_timestamp(), last_error=CASE WHEN attempts>=$2
      THEN 'Dream attempt budget exhausted after lease recovery.'
      ELSE 'Recovered after an expired Dream lease.' END WHERE id IN (SELECT id FROM expired)")
    .bind(KEY).bind(attempts).execute(db).await?;
    Ok(())
}

async fn claim(db: &mut PgConnection, config: &Settings) -> Result<Option<Claim>, sqlx::Error> {
    let token = Uuid::new_v4();
    let retry = sqlx::query_as::<_, Claim>(
        "UPDATE public.dream_receipts SET
     status='running',attempts=attempts+1,lease_token=$2,lease_owner='rust:dream',
     lease_expires_at=clock_timestamp()+make_interval(secs=>$3::integer),
     updated_at=clock_timestamp(),last_error=NULL
     WHERE id=(SELECT id FROM public.dream_receipts WHERE mechanism_key=$1
      AND status='retry' AND attempts<$4 AND available_at<=statement_timestamp()
      ORDER BY available_at,created_at,id LIMIT 1 FOR UPDATE SKIP LOCKED)
     RETURNING id,lease_token,subject_kind,subject_id,prepared_payload",
    )
    .bind(KEY)
    .bind(token)
    .bind(config.lease)
    .bind(config.attempts)
    .fetch_optional(&mut *db)
    .await?;
    if retry.is_some() {
        return Ok(retry);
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
      RETURNING id,lease_token,subject_kind,subject_id,prepared_payload");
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
    Ok(None)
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
    last_error=CASE WHEN $4 THEN 'Dream operation interrupted.' ELSE 'Document structure reconciliation failed.' END
    WHERE id=$1 AND lease_token=$2 AND status='running' AND lease_expires_at>clock_timestamp()")
    .bind(row.id).bind(row.lease_token).bind(attempts).bind(interrupted).execute(&mut *db).await?;
    if changed.rows_affected() == 1 {
        notify(db, row.id).await?;
    }
    Ok(())
}

async fn apply(tx: &mut Tx<'_>, row: &Claim) -> Result<bool, ApiError> {
    let id = row.identity().ok_or(sqlx::Error::RowNotFound)?;
    if !settings(tx).await?.enabled || !idle(tx).await? {
        return Ok(false);
    }
    let owned:Option<Uuid>=sqlx::query_scalar("SELECT id FROM public.dream_receipts
     WHERE id=$1 AND lease_token=$2 AND status='running' AND lease_expires_at>clock_timestamp()
      AND mechanism_key=$3 AND subject_kind=$4 AND subject_id=$5 AND prepared_payload IS NOT DISTINCT FROM $6
     FOR UPDATE").bind(row.id).bind(row.lease_token).bind(KEY).bind(&row.subject_kind)
     .bind(&row.subject_id).bind(&row.prepared_payload).fetch_optional(&mut **tx).await?;
    if owned.is_none() {
        return Ok(false);
    }
    let count = super::structure::scheduled(tx, &row.subject_kind, id).await?;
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
    .bind(count as i32)
    .bind(json!({"identity":id}))
    .execute(&mut **tx)
    .await?;
    if result.rows_affected() != 1 {
        return Ok(false);
    }
    notify(tx, row.id).await?;
    Ok(true)
}

async fn select(tx: &mut Tx<'_>, config: &Settings) -> Result<(Option<Claim>, bool), sqlx::Error> {
    if !sqlx::query_scalar::<_, bool>(
        "SELECT pg_try_advisory_xact_lock(hashtextextended('galaris:dream:scheduler',0))",
    )
    .fetch_one(&mut **tx)
    .await?
    {
        return Ok((None, false));
    }
    recover(tx, config.attempts).await?;
    if !config.enabled
        || !idle(tx).await?
        || sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM public.dream_receipts
       WHERE mechanism_key=$1 AND status='running' AND lease_expires_at>statement_timestamp())",
        )
        .bind(KEY)
        .fetch_one(&mut **tx)
        .await?
    {
        return Ok((None, false));
    }
    let row = claim(tx, config).await?;
    let empty = row.is_none();
    Ok((row, empty))
}

async fn cycle(
    pool: &PgPool,
    shutdown: &CancellationToken,
) -> Result<(Duration, bool), sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL statement_timeout = '10s'")
        .execute(&mut *tx)
        .await?;
    let config = settings(&mut tx).await?;
    let (row, empty) = tokio::select! {
        biased;
        _=shutdown.cancelled()=>return Ok((config.poll,false)),
        result=timeout(config.timeout,select(&mut tx,&config))=> {
            match result {
                Ok(result)=>result?,
                Err(_)=>{
                    tracing::warn!("Dream selection exceeded the claim deadline");
                    return Ok((config.poll,false));
                }
            }
        }
    };
    tx.commit().await?;
    if let Some(row) = row {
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
        let interrupted = tokio::select! {
          biased;
          _=shutdown.cancelled()=>true,
          result=timeout(config.timeout,operation)=> match result {
            Ok(Ok(true))=>return Ok((config.poll,false)),
            Ok(Ok(false))=>true,
            _=>false,
          }
        };
        let mut tx = pool.begin().await?;
        sqlx::query("SET LOCAL statement_timeout = '5s'")
            .execute(&mut *tx)
            .await?;
        settle(&mut tx, &row, config.attempts, interrupted).await?;
        tx.commit().await?;
    }
    Ok((config.poll, empty))
}

pub(crate) async fn serve(pool: PgPool, shutdown: CancellationToken) {
    let mut empty_cycles = 0;
    while !shutdown.is_cancelled() {
        let (base, empty) = match cycle(&pool, &shutdown).await {
            Ok(result) => result,
            Err(_) => {
                tracing::warn!("Dream scheduler iteration failed");
                (Duration::from_secs(5), false)
            }
        };
        let delay = if empty {
            let delay = (base * (1u32 << empty_cycles)).min(base.max(Duration::from_secs(15)));
            empty_cycles = (empty_cycles + 1).min(4);
            delay
        } else {
            empty_cycles = 0;
            base
        };
        tokio::select! {_=shutdown.cancelled()=>return,_=sleep(delay)=>{}}
    }
}
