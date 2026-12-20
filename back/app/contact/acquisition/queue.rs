//! Durable handoff and recovery. No provider work inside a transaction.

use super::super::{
    comparison::{canonical, digest},
    discovery::{ENABLED, capture_enabled},
    keys::Observation,
    phone_key::NativePhone,
};
use super::{Failure, Job, Provider};
use crate::core::params;
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};

pub(super) async fn enabled(db: &mut PgConnection) -> Result<bool, sqlx::Error> {
    let value = params::stored_value_in(db, ENABLED).await?;
    capture_enabled(value.as_deref())
}

// Other instances may still be sleeping until the previous lease expires.
pub(super) async fn wake(db: &mut PgConnection) -> Result<(), sqlx::Error> {
    crate::core::websocket::notify(db, "contact.wake", None, Value::Null).await
}

pub(crate) struct Source {
    pub(crate) agent_id: i32,
    pub(crate) source_kind: String,
    pub(crate) source_ref: String,
    pub(crate) current_text: String,
    pub(crate) messages: Vec<Value>,
    pub(crate) coordinates: Vec<Value>,
}

/// Commit before the source message is consumed. The hash deliberately uses
/// the Python serialization so a replay across an upgrade is idempotent.
#[cfg(test)]
pub(crate) async fn enqueue(pool: &PgPool, source: Source) -> Result<u64, Failure> {
    if source.coordinates.is_empty() {
        return Ok(0);
    }
    let mut tx = pool.begin().await?;
    let inserted = enqueue_in(&mut tx, &source).await?;
    tx.commit().await?;
    Ok(inserted)
}

pub(super) async fn enqueue_in(tx: &mut PgConnection, source: &Source) -> Result<u64, Failure> {
    if !enabled(tx).await? {
        return Ok(0);
    }
    let mut messages = source.messages.as_slice();
    let mut length = 2
        + messages.len().saturating_sub(1) * 2
        + messages
            .iter()
            .map(|m| canonical(m).chars().count())
            .sum::<usize>();
    while length > 32000 && messages.len() > 1 {
        length -= canonical(&messages[0]).chars().count() + 2;
        messages = &messages[1..];
    }
    let text_hash = digest(&source.current_text);
    let chars = source.current_text.chars().collect::<Vec<_>>();
    let mut inserted = 0;
    for chunk in source.coordinates.chunks(100) {
        let mut records = Vec::with_capacity(chunk.len());
        for coordinate in chunk.iter().cloned() {
            let info: Observation = serde_json::from_value(coordinate)?;
            let key = info.key(&NativePhone).map_err(|_| Failure::Invalid)?;
            if chars
                .get(info.start..info.end)
                .is_none_or(|v| v.iter().copied().ne(info.value.chars()))
            {
                return Err(Failure::Invalid);
            }
            let hash = digest(&canonical(&json!([
                source.source_kind,
                source.source_ref,
                text_hash,
                [key.kind, key.platform, key.value]
            ])));
            let current = if chars.len() > 32000 {
                chars[info.start.saturating_sub(8000)..(info.end + 8000).min(chars.len())]
                    .iter()
                    .collect::<String>()
            } else {
                source.current_text.clone()
            };
            records.push(
                json!({"key":hash,"coordinate":info,"context":{"history":messages,"current":current}}),
            );
        }
        inserted += sqlx::query(
            "INSERT INTO public.contact_discovery_jobs
                (id,agent_id,source_kind,source_ref,observation_key,coordinate,context,status)
             SELECT gen_random_uuid(),$1,$2,$3,entry->>'key',entry->'coordinate',entry->'context','pending'
             FROM jsonb_array_elements($4) entry
             ON CONFLICT ON CONSTRAINT uq_contact_discovery_observation DO NOTHING"
        ).bind(source.agent_id).bind(&source.source_kind).bind(&source.source_ref)
            .bind(json!(records)).execute(&mut *tx).await?.rows_affected();
    }
    if inserted > 0 {
        wake(tx).await?;
    }
    Ok(inserted)
}

pub(crate) async fn next_due(pool: &PgPool) -> Result<Option<chrono::DateTime<chrono::Utc>>, sqlx::Error> {
    // This is a wakeup hint only. Claim, inference and application each
    // recheck current capture authority in their own transaction.
    if !capture_enabled(params::stored_value(pool, ENABLED).await?.as_deref())? {
        return Ok(None);
    }
    sqlx::query_scalar(
        "SELECT min(CASE WHEN status='running' THEN lease_expires_at ELSE available_at END)
         FROM public.contact_discovery_jobs WHERE deleted_at IS NULL
           AND (status='running' OR (attempts<5 AND status IN ('pending','retry')))"
    ).fetch_one(pool).await
}

pub(super) async fn claim(pool: &PgPool, provider: &impl Provider) -> Result<Option<Job>, Failure> {
    let mut tx = pool.begin().await?;
    if !enabled(&mut tx).await? {
        return Ok(None);
    }
    let job = sqlx::query_as::<_, Job>(
        "SELECT id,agent_id,source_kind,source_ref,coordinate,context,prepared,gen_random_uuid() AS token
         FROM public.contact_discovery_jobs WHERE attempts<5 AND deleted_at IS NULL
           AND ((status IN ('pending','retry') AND available_at<=clock_timestamp())
             OR (status='running' AND lease_expires_at<=clock_timestamp()))
         ORDER BY available_at,created_at,id LIMIT 1 FOR UPDATE SKIP LOCKED"
    ).fetch_optional(&mut *tx).await?;
    let Some(job) = job else {
        sqlx::query(
            "UPDATE public.contact_discovery_jobs SET status='error',lease_token=NULL,lease_expires_at=NULL,
                last_error='Contact attempt budget exhausted after lease recovery.'
             WHERE deleted_at IS NULL AND status='running' AND attempts>=5 AND lease_expires_at<=clock_timestamp()"
        ).execute(&mut *tx).await?;
        tx.commit().await?;
        return Ok(None);
    };
    if provider.budget_blocked(&mut tx, &job).await? {
        sqlx::query(
            "UPDATE public.contact_discovery_jobs SET status='retry',lease_token=NULL,lease_expires_at=NULL,
                available_at=clock_timestamp()+interval '60 seconds' WHERE id=$1"
        ).bind(job.id).execute(&mut *tx).await?;
        tx.commit().await?;
        return Ok(None);
    }
    sqlx::query(
        "UPDATE public.contact_discovery_jobs SET status='running',attempts=attempts+1,
            lease_token=$2,lease_expires_at=clock_timestamp()+interval '300 seconds' WHERE id=$1",
    )
    .bind(job.id)
    .bind(job.token)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Some(job))
}

pub(super) async fn checkpoint(
    pool: &PgPool,
    job: &Job,
    value: Value,
    cost: f64,
) -> Result<(), Failure> {
    if !cost.is_finite() || cost < 0. {
        return Err(Failure::Invalid);
    }
    let update = sqlx::query(
        "UPDATE public.contact_discovery_jobs SET prepared=$3,cost=cost+$4 WHERE id=$1
            AND status='running' AND lease_token=$2 AND lease_expires_at>clock_timestamp() AND deleted_at IS NULL"
    ).bind(job.id).bind(job.token).bind(value).bind(cost).execute(pool).await?;
    if update.rows_affected() != 1 {
        return Err(Failure::LostLease);
    }
    Ok(())
}

pub(super) async fn release(pool: &PgPool, job: &Job, error: Failure) -> Result<(), Failure> {
    // Persist only a closed code. No provider body or exception detail.
    let code = match error {
        Failure::Invalid => "ValueError",
        Failure::Provider => "ProviderError",
        Failure::Budget => "BudgetUnavailable",
        Failure::Interrupted => "Interrupted",
        Failure::Timeout => "TimeoutError",
        Failure::Storage => "StorageError",
        Failure::LostLease => return Ok(()),
    };
    let mut tx = pool.begin().await?;
    let retry = sqlx::query_scalar::<_, bool>(
        "UPDATE public.contact_discovery_jobs SET lease_token=NULL,lease_expires_at=NULL,last_error=$3,
          status=CASE WHEN attempts>=5 AND NOT $4 THEN 'error' ELSE 'retry' END,
          attempts=greatest(0,attempts-CASE WHEN $4 THEN 1 ELSE 0 END),
          available_at=clock_timestamp()+interval '1 second' *
            CASE WHEN $3='Interrupted' THEN 0 WHEN $3='BudgetUnavailable' THEN 60 ELSE power(2,attempts) END
         WHERE id=$1 AND status='running' AND lease_token=$2 AND deleted_at IS NULL
         RETURNING status='retry' AND attempts<5"
    ).bind(job.id).bind(job.token).bind(code).bind(matches!(error, Failure::Interrupted | Failure::Budget))
        .fetch_optional(&mut *tx).await?;
    if retry == Some(true) {
        wake(&mut tx).await?;
    }
    tx.commit().await?;
    Ok(())
}
