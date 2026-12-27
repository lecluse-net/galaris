//! Durable run and receipt transitions. Each mutating step holds the run fence.
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use super::contracts::{Failure, MAX_OUTPUTS, MediaType, Snapshot, Status};

mod requests;
pub(crate) use requests::{ResultView, authorize_generation};
pub(super) use requests::{callback_matches, enqueue_in, lock_invocation, managed_by, read_in};

#[derive(Debug)]
pub(crate) enum RunError {
    Database(sqlx::Error),
    LostLease,
    InvalidCheckpoint,
    InvalidOutput,
    IdempotencyConflict,
    Unauthorized,
    UnsupportedScope,
    StorageUnavailable,
    Admission(crate::app::llm::model_admission::AdmissionError),
    Journal(crate::app::llm::store::StoreError),
}

impl From<sqlx::Error> for RunError {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}

#[derive(sqlx::FromRow)]
pub(crate) struct Lease {
    pub id: Uuid,
    pub token: Uuid,
    pub agent_id: i32,
    pub work_id: Option<Uuid>,
    pub input: Value,
    pub authority: Value,
    pub dispatch: Value,
    pub callback_token: String,
    pub checkpoint: Value,
    pub status: String,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Next<'a> {
    Submit,
    Poll(&'a str),
    Deliver(usize),
    Uncertain,
}

pub(crate) fn initial_checkpoint() -> Value {
    json!({"multimedia_version":1,"multimedia_executor":"rust"})
}

pub(super) async fn check_managed_store_in(
    tx: &mut Transaction<'_, Postgres>,
    path: &std::path::Path,
) -> Result<(), RunError> {
    #[cfg(target_os = "linux")]
    {
        use crate::core::storage::{DiskError, DiskIdentity};
        let map = |error| match error {
            DiskError::Database(error) => RunError::Database(error),
            _ => RunError::StorageUnavailable,
        };
        DiskIdentity::select(tx, path)
            .await
            .map_err(map)?
            .check_writable()
            .await
            .map_err(map)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (tx, path);
        Err(RunError::StorageUnavailable)
    }
}

impl Lease {
    pub(crate) fn next(&self) -> Result<Next<'_>, RunError> {
        next(&self.checkpoint)
    }
}

fn next(checkpoint: &Value) -> Result<Next<'_>, RunError> {
    let invalid = RunError::InvalidCheckpoint;
    if !checkpoint.is_object()
        || checkpoint
            .get("multimedia_version")
            .is_some_and(|v| v.as_u64() != Some(1))
    {
        return Err(invalid);
    }
    let external = match checkpoint.get("external_id").filter(|v| !v.is_null()) {
        Some(id) => Some(super::provider::identifier(id).ok_or(RunError::InvalidCheckpoint)?),
        None => None,
    };
    let submission = checkpoint.get("submission").filter(|v| !v.is_null());
    if submission.is_some_and(|v| !matches!(v.as_str(), Some("started" | "accepted" | "unknown"))) {
        return Err(RunError::InvalidCheckpoint);
    }
    if checkpoint
        .get("provider_state")
        .filter(|v| !v.is_null())
        .is_some_and(|v| {
            !matches!(
                v.as_str(),
                Some("running" | "waiting" | "unknown" | "success" | "error" | "cancelled")
            )
        })
    {
        return Err(RunError::InvalidCheckpoint);
    }
    let count = match checkpoint.get("output_count") {
        Some(count) => count
            .as_u64()
            .filter(|n| *n <= MAX_OUTPUTS as u64)
            .ok_or(RunError::InvalidCheckpoint)? as usize,
        None => 0,
    };
    if checkpoint["provider_state"] == "success" {
        return if count == 0 {
            Err(RunError::InvalidCheckpoint)
        } else {
            Ok(Next::Deliver(count))
        };
    }
    if matches!(
        checkpoint["provider_state"].as_str(),
        Some("cancelled" | "error")
    ) {
        return Err(RunError::InvalidCheckpoint);
    }
    Ok(if let Some(id) = external {
        Next::Poll(id)
    } else if submission.is_some()
        || !checkpoint["provider_outcome"].is_null()
        || !checkpoint["provider_state"].is_null()
        || !checkpoint["call_id"].is_null()
        || count != 0
    {
        Next::Uncertain
    } else {
        Next::Submit
    })
}

pub(super) const LEASE_SECONDS: i32 = 25 * 60;

/// Extend only the current claim and the delivery started by that same
/// claim. Never revive an expired worker or an uncertain earlier delivery.
pub(super) async fn renew(pool: &PgPool, lease: &Lease) -> Result<(), RunError> {
    let owned: bool = sqlx::query_scalar(
        "WITH active AS (
           SELECT id,lease_expires_at FROM multimedia_generations
           WHERE id=$1 AND lease_token=$2 AND NOT authorization_settled
             AND lease_expires_at > clock_timestamp() FOR UPDATE
         ), renewed AS (
           UPDATE multimedia_generations g SET lease_expires_at=clock_timestamp()+make_interval(secs=>$3)
           FROM active a WHERE g.id=a.id
           RETURNING g.id,g.lease_expires_at,a.lease_expires_at previous
         ), deliveries AS (
           UPDATE multimedia_output_receipts r SET delivery_lease_until=n.lease_expires_at
           FROM renewed n WHERE r.generation_id=n.id AND r.delivery_started AND r.uri IS NULL
             AND r.delivery_lease_until=n.previous
         ) SELECT EXISTS (SELECT FROM renewed)",
    ).bind(lease.id).bind(lease.token).bind(LEASE_SECONDS as f64).fetch_one(pool).await?;
    if owned {
        Ok(())
    } else {
        Err(RunError::LostLease)
    }
}

#[cfg(test)]
pub(crate) async fn claim(pool: &PgPool, id: Uuid) -> Result<Option<Lease>, RunError> {
    Ok(sqlx::query_as(
        "UPDATE multimedia_generations SET lease_token=$2, lease_expires_at=now()+make_interval(secs=>$3)
         WHERE id=$1 AND status IN ('queued','running','waiting','cancelling','unknown','success','error','cancelled')
         AND (lease_expires_at IS NULL OR lease_expires_at <= now())
         AND NOT authorization_settled
         RETURNING id, lease_token AS token, agent_id, work_id, input, authority, dispatch, callback_token, checkpoint, status",
    ).bind(id).bind(Uuid::new_v4()).bind(LEASE_SECONDS as f64).fetch_optional(pool).await?)
}

#[derive(Clone, Copy)]
pub(super) enum WorkerScope {
    ManagedPrincipal,
    #[cfg(test)]
    RustFixtures,
}

/// Claim at most one due Rust run without adopting Python v1 rows.
pub(super) async fn claim_next(
    pool: &PgPool,
    scope: WorkerScope,
) -> Result<Option<Lease>, RunError> {
    Ok(sqlx::query_as(concat!(
        "WITH candidate AS (SELECT g.id ",
        include_str!("store/pending.sql"),
        " AND (g.lease_expires_at IS NULL OR g.lease_expires_at <= now())
           ORDER BY g.updated_at,g.id LIMIT 1 FOR UPDATE SKIP LOCKED
         )
         UPDATE multimedia_generations g SET lease_token=$2,lease_expires_at=now()+make_interval(secs=>$3)
         FROM candidate c WHERE g.id=c.id
         RETURNING g.id,g.lease_token AS token,g.agent_id,g.work_id,g.input,g.authority,g.dispatch,
                   g.callback_token,g.checkpoint,g.status",
    ))
    .bind(matches!(scope, WorkerScope::ManagedPrincipal))
    .bind(Uuid::new_v4())
    .bind(LEASE_SECONDS as f64)
    .fetch_optional(pool)
    .await?)
}

/// Include due rows skipped under a competing lock. The scheduler retries
/// those promptly and sleeps until the earliest durable retry otherwise.
pub(super) async fn next_due(
    pool: &PgPool,
    scope: WorkerScope,
) -> Result<Option<DateTime<Utc>>, sqlx::Error> {
    sqlx::query_scalar(concat!(
        "SELECT min(coalesce(g.lease_expires_at, now())) ",
        include_str!("store/pending.sql"),
    ))
    .bind(matches!(scope, WorkerScope::ManagedPrincipal))
    .fetch_one(pool)
    .await
}

pub(crate) async fn settled_outcome(
    tx: &mut Transaction<'_, Postgres>,
    lease: &Lease,
) -> Result<Option<Snapshot>, RunError> {
    let (status, output, error): (String, Option<Value>, Option<Value>) = sqlx::query_as(
        "SELECT status,output,error FROM multimedia_generations WHERE id=$1
         AND lease_token=$2 AND lease_expires_at>clock_timestamp() AND NOT authorization_settled FOR UPDATE",
    )
    .bind(lease.id)
    .bind(lease.token)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(RunError::LostLease)?;
    let status = Status::parse(&status).ok_or(RunError::InvalidCheckpoint)?;
    if !status.terminal()
        && !(status == Status::Unknown
            && error
                .as_ref()
                .is_some_and(|e| e["code"] == "submission_unknown"))
    {
        return Ok(None);
    }
    let error = error
        .map(serde_json::from_value::<Failure>)
        .transpose()
        .map_err(|_| RunError::InvalidCheckpoint)?;
    Ok(Some(Snapshot {
        status,
        output,
        error,
    }))
}

pub(crate) async fn mark_settled(
    tx: &mut Transaction<'_, Postgres>,
    lease: &Lease,
    scheduled: bool,
) -> Result<(), RunError> {
    // The row is locked by settled_outcome. Release the lease in the same
    // commit as the receipt, including when recovering a terminal generation.
    sqlx::query(
        "UPDATE multimedia_generations SET authorization_settled=true,
            lease_token=NULL,lease_expires_at=NULL,
            updated_at=CASE WHEN $2 THEN clock_timestamp() ELSE updated_at END
         WHERE id=$1",
    )
    .bind(lease.id)
    .bind(scheduled)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub(crate) async fn release(
    pool: &PgPool,
    lease: &Lease,
    scheduled: bool,
    failed: bool,
) -> Result<(), RunError> {
    sqlx::query(
        "UPDATE multimedia_generations SET lease_token=NULL,
            lease_expires_at=CASE
                WHEN NOT $3 OR authorization_settled THEN NULL
                WHEN $4 OR error IS NOT NULL OR status='unknown' THEN clock_timestamp()+interval '30 seconds'
                WHEN status IN ('running','waiting','cancelling') THEN clock_timestamp()+interval '10 seconds'
                ELSE NULL END,
            updated_at=CASE WHEN $3 THEN clock_timestamp() ELSE updated_at END
        WHERE id=$1 AND lease_token=$2",
    )
    .bind(lease.id)
    .bind(lease.token)
    .bind(scheduled)
    .bind(failed)
    .execute(pool)
    .await?;
    Ok(())
}

pub(crate) async fn lock(
    tx: &mut Transaction<'_, Postgres>,
    lease: &Lease,
) -> Result<Value, RunError> {
    sqlx::query_scalar(
        "SELECT checkpoint FROM multimedia_generations WHERE id=$1 AND lease_token=$2
         AND lease_expires_at>clock_timestamp() AND NOT authorization_settled
         AND status IN ('queued','running','waiting','cancelling','unknown') FOR UPDATE",
    )
    .bind(lease.id)
    .bind(lease.token)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(RunError::LostLease)
}

async fn save(
    tx: &mut Transaction<'_, Postgres>,
    lease: &Lease,
    checkpoint: Value,
    status: Status,
    output: Option<Value>,
    error: Option<Value>,
) -> Result<(), RunError> {
    sqlx::query(
        "UPDATE multimedia_generations SET checkpoint=$2,status=$3,output=$4,error=$5,updated_at=now()
         WHERE id=$1",
    ).bind(lease.id).bind(checkpoint).bind(status.name()).bind(output).bind(error)
        .execute(&mut **tx).await?;
    Ok(())
}

pub(crate) async fn begin_submission(
    tx: &mut Transaction<'_, Postgres>,
    lease: &Lease,
    call_id: Uuid,
) -> Result<(), RunError> {
    let mut checkpoint = lock(tx, lease).await?;
    if next(&checkpoint)? != Next::Submit {
        return Err(RunError::InvalidCheckpoint);
    }
    checkpoint["multimedia_version"] = json!(1);
    checkpoint["submission"] = json!("started");
    checkpoint["call_id"] = json!(call_id);
    save(tx, lease, checkpoint, Status::Running, None, None).await?;
    Ok(())
}

fn accept_id(checkpoint: &mut Value, id: Option<&str>) -> Result<(), RunError> {
    if let Some(id) = id {
        let value = json!(id);
        if super::provider::identifier(&value).is_none()
            || (!checkpoint["external_id"].is_null() && checkpoint["external_id"] != value)
        {
            return Err(RunError::InvalidOutput);
        }
        checkpoint["external_id"] = value;
        checkpoint["submission"] = json!("accepted");
    }
    Ok(())
}

pub(crate) async fn observe(
    pool: &PgPool,
    lease: &Lease,
    id: Option<&str>,
    status: Status,
    code: Option<(&str, &str)>,
    cost: Option<f64>,
) -> Result<(), RunError> {
    let mut tx = pool.begin().await?;
    let mut checkpoint = lock(&mut tx, lease).await?;
    let phase = next(&checkpoint)?;
    if matches!(phase, Next::Deliver(_))
        || (checkpoint["provider_outcome"] == "success"
            && matches!(status, Status::Error | Status::Cancelled))
    {
        return Err(RunError::InvalidCheckpoint);
    }
    accept_id(&mut checkpoint, id)?;
    checkpoint["provider_state"] = json!(if status == Status::Cancelling {
        "waiting"
    } else {
        status.name()
    });
    if status == Status::Unknown && checkpoint["external_id"].is_null() {
        checkpoint["submission"] = json!("unknown");
    }
    if status == Status::Cancelled {
        checkpoint["remote_cancellation_confirmed"] = json!(true);
    }
    if let Some(cost) = cost {
        checkpoint["cost"] = json!(cost);
    }
    let error = code.map(|(code, message)| json!({"code":code,"message":message}));
    let output = (status == Status::Cancelled).then(|| {
        json!({"cost":checkpoint["cost"],
        "cost_quality":if checkpoint["cost"].is_null() {"unknown"} else {"exact"}})
    });
    save(&mut tx, lease, checkpoint, status, output, error).await?;
    tx.commit().await?;
    Ok(())
}

/// A lost status response says nothing about the remote task. Leave the last
/// checkpoint intact so the next attempt polls the same task instead of submitting.
pub(crate) async fn provider_retry(pool: &PgPool, lease: &Lease) -> Result<(), RunError> {
    let mut tx = pool.begin().await?;
    let checkpoint = lock(&mut tx, lease).await?;
    let status = if lease.status == Status::Cancelling.name() {
        Status::Cancelling
    } else {
        Status::Waiting
    };
    save(
        &mut tx,
        lease,
        checkpoint,
        status,
        None,
        Some(json!({"code":"provider_retrying", "message":
            "The provider result is temporarily unavailable. Tracking will retry automatically."})),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

/// A retired operation must never submit, poll or publish, even after a crash.
/// Preserve the original checkpoint, including any external task identifier.
pub(super) async fn close_retired_operation(pool: &PgPool, lease: &Lease) -> Result<(), RunError> {
    let mut tx = pool.begin().await?;
    let checkpoint = lock(&mut tx, lease).await?;
    crate::app::agent::execution::media::retire_video_calls_in(
        &mut tx, lease.id, lease.agent_id, lease.work_id,
    )
    .await
    .map_err(RunError::Journal)?;
    save(
        &mut tx,
        lease,
        checkpoint,
        Status::Error,
        None,
        Some(json!({"code":"operation_retired", "message":
            "This operation is no longer supported. No remote cancellation was requested."})),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Close the local operation without claiming remote cancellation or erasing
/// evidence of a provider call that already occurred.
pub(crate) async fn close_denied_operation(pool: &PgPool, lease: &Lease) -> Result<(), RunError> {
    let mut tx = pool.begin().await?;
    let checkpoint = lock(&mut tx, lease).await?;
    save(
        &mut tx,
        lease,
        checkpoint,
        Status::Error,
        None,
        Some(json!({"code":"authorization_unavailable", "message":
            "The operation authorization is no longer available"})),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

#[derive(Serialize)]
pub(crate) struct Identity<'a> {
    pub external_id: &'a str,
    pub media_type: &'a str,
}

pub(crate) async fn announce_outputs(
    pool: &PgPool,
    lease: &Lease,
    id: Option<&str>,
    identities: &[Identity<'_>],
    cost: Option<f64>,
) -> Result<(), RunError> {
    if !(1..=MAX_OUTPUTS).contains(&identities.len()) {
        return Err(RunError::InvalidOutput);
    }
    let mut tx = pool.begin().await?;
    let mut checkpoint = lock(&mut tx, lease).await?;
    if matches!(next(&checkpoint)?, Next::Deliver(_)) {
        return Err(RunError::InvalidCheckpoint);
    }
    accept_id(&mut checkpoint, id)?;
    let identity = json!(identities);
    if !checkpoint["output_identity"].is_null() && checkpoint["output_identity"] != identity {
        return Err(RunError::InvalidOutput);
    }
    checkpoint["output_identity"] = identity;
    checkpoint["provider_outcome"] = json!("success");
    checkpoint["provider_state"] = json!("waiting");
    if let Some(cost) = cost {
        checkpoint["cost"] = json!(cost);
    }
    save(&mut tx, lease, checkpoint, Status::Waiting, None, None).await?;
    tx.commit().await?;
    Ok(())
}

pub(super) async fn receipt_ordinals(
    pool: &PgPool,
    lease: &Lease,
) -> Result<Vec<i32>, RunError> {
    Ok(sqlx::query_scalar(
        "SELECT ordinal FROM multimedia_output_receipts
         WHERE generation_id=$1 AND ordinal>=0 AND ordinal<$2",
    )
    .bind(lease.id)
    .bind(MAX_OUTPUTS as i32)
    .fetch_all(pool)
    .await?)
}

pub(crate) async fn save_receipt(
    pool: &PgPool,
    lease: &Lease,
    ordinal: i32,
    external_id: &str,
    media: MediaType,
    content: Vec<u8>,
) -> Result<(), RunError> {
    if !media.valid(&content) || !(0..MAX_OUTPUTS as i32).contains(&ordinal) {
        return Err(RunError::InvalidOutput);
    }
    let mut tx = pool.begin().await?;
    let checkpoint = lock(&mut tx, lease).await?;
    if checkpoint["output_identity"][ordinal as usize]
        != json!(Identity {
            external_id,
            media_type: media.name()
        })
    {
        return Err(RunError::InvalidOutput);
    }
    sqlx::query(
        "INSERT INTO multimedia_output_receipts(id,generation_id,ordinal,external_id,media_type,content,delivery_started)
         VALUES($1,$2,$3,$4,$5,$6,false) ON CONFLICT(generation_id,ordinal) DO NOTHING",
    ).bind(Uuid::new_v4()).bind(lease.id).bind(ordinal).bind(external_id).bind(media.name()).bind(content)
        .execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}

pub(crate) async fn outputs_ready(
    pool: &PgPool,
    lease: &Lease,
    count: usize,
) -> Result<(), RunError> {
    let mut tx = pool.begin().await?;
    let mut checkpoint = lock(&mut tx, lease).await?;
    let matching: i64 = sqlx::query_scalar("SELECT count(*) FROM multimedia_output_receipts r
        JOIN jsonb_array_elements($2::jsonb) WITH ORDINALITY AS i(value,n)
        ON r.ordinal=i.n-1 AND r.external_id=i.value->>'external_id' AND r.media_type=i.value->>'media_type'
        WHERE r.generation_id=$1 AND (r.content IS NOT NULL OR r.uri IS NOT NULL)")
        .bind(lease.id).bind(&checkpoint["output_identity"]).fetch_one(&mut *tx).await?;
    if matching != count as i64 || !(1..=MAX_OUTPUTS).contains(&count) {
        return Err(RunError::InvalidOutput);
    }
    checkpoint["submission"] = json!("accepted");
    checkpoint["provider_state"] = json!("success");
    checkpoint["output_count"] = json!(count);
    save(&mut tx, lease, checkpoint, Status::Waiting, None, None).await?;
    tx.commit().await?;
    Ok(())
}

#[derive(sqlx::FromRow, Serialize)]
pub(crate) struct ReceiptInfo {
    pub id: Uuid,
    pub ordinal: i32,
    pub media_type: String,
    pub delivery_started: bool,
    pub delivery_attempts: i32,
    pub delivery_lease_until: Option<DateTime<Utc>>,
    pub uri: Option<String>,
}

pub(crate) async fn list_receipts<'e>(
    database: impl sqlx::PgExecutor<'e>,
    run: Uuid,
) -> Result<Vec<ReceiptInfo>, sqlx::Error> {
    sqlx::query_as(
        "SELECT id,ordinal,media_type,delivery_started,delivery_attempts,delivery_lease_until,uri
        FROM multimedia_output_receipts WHERE generation_id=$1 ORDER BY ordinal",
    )
    .bind(run)
    .fetch_all(database)
    .await
}

#[derive(sqlx::FromRow)]
pub(crate) struct Delivery {
    pub id: Uuid,
    pub ordinal: i32,
    pub media_type: String,
    pub content: Vec<u8>,
    pub delivery_attempts: i32,
}

pub(super) async fn begin_delivery_in(
    tx: &mut Transaction<'_, Postgres>,
    lease: &Lease,
    ordinal: i32,
) -> Result<Option<Delivery>, RunError> {
    // Recheck the deadline after the authorization work while its locks
    // are still held. Commit the resulting fence before the external effect.
    let checkpoint = lock(tx, lease).await?;
    if !matches!(next(&checkpoint)?, Next::Deliver(count) if (0..count as i32).contains(&ordinal)) {
        return Err(RunError::InvalidCheckpoint);
    }
    let delivery: Option<Delivery> = sqlx::query_as(
        "UPDATE multimedia_output_receipts SET delivery_started=true,delivery_attempts=delivery_attempts+1,
         delivery_lease_until=(SELECT lease_expires_at FROM multimedia_generations WHERE id=$1)
         WHERE generation_id=$1 AND ordinal=$2 AND NOT delivery_started AND uri IS NULL
         AND octet_length(content)>0
         RETURNING id,ordinal,media_type,content,delivery_attempts",
    ).bind(lease.id).bind(ordinal).fetch_optional(&mut **tx).await?;
    if let Some(ref delivery) = delivery
        && !MediaType::from_name(&delivery.media_type)
            .is_some_and(|media| media.valid(&delivery.content))
    {
        return Err(RunError::InvalidOutput);
    }
    Ok(delivery)
}

pub(crate) async fn confirm_delivery(
    pool: &PgPool,
    lease: &Lease,
    delivery: &Delivery,
    uri: &str,
) -> Result<(), RunError> {
    if !uri.split_once("://").is_some_and(|(scheme, locator)| {
        !scheme.is_empty() && !locator.is_empty() && !matches!(scheme, "http" | "https")
    }) || uri.chars().count() > 2048
        || uri.chars().any(char::is_control)
    {
        return Err(RunError::InvalidOutput);
    }
    let mut tx = pool.begin().await?;
    lock(&mut tx, lease).await?;
    confirm_delivery_in(&mut tx, lease, delivery.id, delivery.delivery_attempts, uri).await?;
    tx.commit().await?;
    Ok(())
}

async fn confirm_delivery_in(
    tx: &mut Transaction<'_, Postgres>,
    lease: &Lease,
    receipt: Uuid,
    attempt: i32,
    uri: &str,
) -> Result<(), RunError> {
    let result = sqlx::query(
        "UPDATE multimedia_output_receipts SET uri=$4,content=NULL,delivery_lease_until=NULL
        WHERE generation_id=$1 AND id=$2 AND delivery_attempts=$3 AND delivery_started
        AND delivery_lease_until > clock_timestamp() AND uri IS NULL",
    )
    .bind(lease.id)
    .bind(receipt)
    .bind(attempt)
    .bind(uri)
    .execute(&mut **tx)
    .await?;
    if result.rows_affected() != 1 {
        return Err(RunError::LostLease);
    }
    Ok(())
}

#[cfg(target_os = "linux")]
pub(crate) async fn deliver_managed_in(
    tx: &mut Transaction<'_, Postgres>,
    lease: &Lease,
    delivery: Delivery,
    root: &std::path::Path,
) -> Result<(), RunError> {
    use crate::app::file_share::managed;
    if lease.input["destination"] != "file://" {
        return Err(RunError::InvalidCheckpoint);
    }
    let started: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM multimedia_output_receipts WHERE id=$1 AND generation_id=$2
         AND delivery_attempts=$3 AND delivery_started AND uri IS NULL
         AND delivery_lease_until > clock_timestamp() FOR UPDATE",
    )
    .bind(delivery.id)
    .bind(lease.id)
    .bind(delivery.delivery_attempts)
    .fetch_optional(&mut **tx)
    .await?;
    if started.is_none() {
        return Err(RunError::LostLease);
    }
    let extension = match MediaType::from_name(&delivery.media_type) {
        Some(MediaType::Mp3) => "mp3",
        Some(MediaType::Wav) => "wav",
        None => return Err(RunError::InvalidOutput),
    };
    let uri = managed::create(
        tx,
        root,
        managed::Create {
            id: delivery.id,
            agent_id: lease.agent_id,
            name: &format!("{}-{}.{extension}", lease.id, delivery.ordinal),
            media_type: &delivery.media_type,
            content: delivery.content,
        },
    )
    .await
    .map_err(|error| match error {
        managed::ManagedError::Database(error) => RunError::Database(error),
        _ => RunError::InvalidOutput,
    })?;
    confirm_delivery_in(tx, lease, delivery.id, delivery.delivery_attempts, &uri).await
}

pub(crate) async fn finish(pool: &PgPool, lease: &Lease) -> Result<bool, RunError> {
    let mut tx = pool.begin().await?;
    let checkpoint = lock(&mut tx, lease).await?;
    let Next::Deliver(count) = next(&checkpoint)? else {
        return Err(RunError::InvalidCheckpoint);
    };
    let files: Vec<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object('uri',uri,'media_type',media_type,'external_id',external_id)
         FROM multimedia_output_receipts WHERE generation_id=$1 AND uri IS NOT NULL ORDER BY ordinal",
    ).bind(lease.id).fetch_all(&mut *tx).await?;
    if files.len() != count {
        return Ok(false);
    }
    let output = json!({"files":files,"model":lease.input["request"]["model"],"cost":checkpoint["cost"],
        "cost_quality":if checkpoint["cost"].is_null() {"unknown"} else {"exact"}});
    save(
        &mut tx,
        lease,
        checkpoint,
        Status::Success,
        Some(output),
        None,
    )
    .await?;
    tx.commit().await?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_fresh_supported_checkpoint_allows_a_submission() {
        assert_eq!(next(&json!({})).unwrap(), Next::Submit);
        for pending in [
            json!({"submission":"started","call_id":Uuid::nil()}),
            json!({"provider_outcome":"success","provider_state":"waiting"}),
            json!({"call_id":Uuid::nil()}),
        ] {
            assert_eq!(next(&pending).unwrap(), Next::Uncertain);
        }
        assert_eq!(
            next(&json!({"submission":"accepted","external_id":"123"})).unwrap(),
            Next::Poll("123")
        );
        assert_eq!(
            next(&json!({"provider_state":"success","output_count":3})).unwrap(),
            Next::Deliver(3)
        );
        // The task ID is encoded as a query value, never a path component.
        assert_eq!(
            next(&json!({"external_id":".."})).unwrap(),
            Next::Poll("..")
        );
        for malformed in [
            json!({"multimedia_version":2}),
            json!({"external_id":""}),
            json!({"provider_state":"success"}),
            json!({"submission":"other"}),
        ] {
            assert!(next(&malformed).is_err());
        }
    }
}

pub(crate) async fn delivery_uncertain(pool: &PgPool, lease: &Lease) -> Result<(), RunError> {
    let mut tx = pool.begin().await?;
    let checkpoint = lock(&mut tx, lease).await?;
    let error = json!({"code":"delivery_unknown",
        "message":"File creation was interrupted. Check the destination before retrying delivery."});
    save(
        &mut tx,
        lease,
        checkpoint,
        Status::Unknown,
        None,
        Some(error),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

#[derive(Debug)]
pub(crate) enum RepairError {
    Missing,
    Rejected(&'static str),
    Conflict,
    Unavailable,
    Database(sqlx::Error),
}

impl From<sqlx::Error> for RepairError {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}

pub(crate) enum Repair<'a> {
    RetryAbsent,
    Attach(&'a str),
}

impl Repair<'_> {
    fn fields(&self) -> (&'static str, Option<&str>) {
        match self {
            Self::RetryAbsent => ("retry_absent", None),
            Self::Attach(uri) => ("attach", Some(uri)),
        }
    }
}

// The recovery contract accepts v1 checkpoints produced by either worker.
// Inspect the saved metadata without trying to schedule another provider step.
fn valid_repair_checkpoint(value: &Value) -> bool {
    let Some(fields) = value.as_object() else {
        return false;
    };
    fields
        .get("multimedia_version")
        .is_none_or(|v| v.as_u64() == Some(1))
        && fields
            .get("output_count")
            .is_none_or(|v| v.as_u64().is_some_and(|count| count <= MAX_OUTPUTS as u64))
        && (value["submission"].is_null()
            || matches!(
                value["submission"].as_str(),
                Some("started" | "accepted" | "unknown")
            ))
        && (value["provider_state"].is_null()
            || matches!(
                value["provider_state"].as_str(),
                Some("running" | "waiting" | "unknown" | "success" | "error" | "cancelled")
            ))
        && ["external_id", "call_id"]
            .into_iter()
            .all(|key| value[key].is_null() || value[key].is_string())
        && fields.get("output_manifest").is_none_or(|v| {
            v.as_array().is_some_and(|entries| {
                entries.len() <= MAX_OUTPUTS
                    && entries.iter().all(|entry| {
                        entry["external_id"].is_string()
                            && entry["media_type"].is_string()
                            && (entry["url"].is_null() || entry["url"].is_string())
                    })
            })
        })
}

fn canonical_file_uri(uri: &str) -> Result<String, RepairError> {
    let (scheme, path) = uri.trim().split_once("://").ok_or(RepairError::Conflict)?;
    let scheme = scheme.to_ascii_lowercase();
    if scheme == "file" {
        let file = Uuid::parse_str(path).map_err(|_| RepairError::Conflict)?;
        if !path.eq_ignore_ascii_case(&file.to_string()) {
            return Err(RepairError::Conflict);
        }
        return Ok(format!("file://{file}"));
    }
    if path.ends_with('/')
        || scheme.is_empty()
        || !scheme.as_bytes()[0].is_ascii_lowercase()
        || !scheme
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"+.-".contains(&b))
    {
        return Err(RepairError::Conflict);
    }
    let path =
        crate::app::file_share::normalized_file_locator(path).ok_or(RepairError::Conflict)?;
    if matches!(scheme.as_str(), "document" | "data") {
        let (document, attachment) = path
            .split_once("/attachments/")
            .ok_or(RepairError::Conflict)?;
        let document = Uuid::parse_str(document).map_err(|_| RepairError::Conflict)?;
        let attachment = Uuid::parse_str(attachment).map_err(|_| RepairError::Conflict)?;
        return Ok(format!("{scheme}://{document}/attachments/{attachment}"));
    }
    let result = format!("{scheme}://{path}");
    if result.chars().count() > 2048 {
        return Err(RepairError::Conflict);
    }
    Ok(result)
}

/// The caller must lock the effective SERVICE_EDIT grant and validate run scope.
pub(crate) async fn resolve_delivery(
    tx: &mut Transaction<'_, Postgres>,
    run: Uuid,
    receipt: Uuid,
    actor: i32,
    attempt: i32,
    evidence: &str,
    repair: Repair<'_>,
    state: &crate::core::http::AppState,
) -> Result<(), RepairError> {
    let (status, checkpoint, agent): (String, Value, i32) = sqlx::query_as(
        "SELECT status,checkpoint,agent_id FROM multimedia_generations WHERE id=$1 FOR UPDATE",
    )
    .bind(run)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(RepairError::Missing)?;
    if !valid_repair_checkpoint(&checkpoint) {
        return Err(RepairError::Rejected("Invalid multimedia checkpoint"));
    }
    if Status::parse(&status).is_none_or(Status::terminal) {
        return Err(RepairError::Rejected("A terminal result cannot be changed"));
    }
    let (current, waiting, leased, durable): (i32, bool, bool, bool) = sqlx::query_as(
        "SELECT delivery_attempts,delivery_started AND uri IS NULL,
         coalesce(delivery_lease_until > clock_timestamp(),false),content IS NOT NULL
         FROM multimedia_output_receipts WHERE id=$1 AND generation_id=$2 FOR UPDATE",
    )
    .bind(receipt)
    .bind(run)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(RepairError::Missing)?;
    let previous: Option<(String, String, Option<String>)> = sqlx::query_as(
        "SELECT decision,evidence,uri FROM multimedia_delivery_resolutions WHERE receipt_id=$1 AND attempt_number=$2",
    ).bind(receipt).bind(attempt).fetch_optional(&mut **tx).await?;
    let (decision, uri) = repair.fields();
    if let Some((prior_decision, recorded, prior_uri)) = previous {
        return if prior_decision == decision && recorded == evidence && prior_uri.as_deref() == uri
        {
            Ok(())
        } else {
            Err(RepairError::Rejected(
                "This delivery attempt already has a different resolution",
            ))
        };
    }
    if current != attempt || !waiting {
        return Err(RepairError::Rejected(
            "This receipt is not awaiting repair of the specified attempt",
        ));
    }
    if leased {
        return Err(RepairError::Rejected(
            "The delivery lease is still active; allow its owner to finish",
        ));
    }
    if !durable {
        return Err(RepairError::Rejected(
            "The durable output content is missing",
        ));
    }
    if let Some(uri) = uri {
        let canonical = canonical_file_uri(uri)?;
        verify_attachment(tx, agent, receipt, &canonical, state).await?;
        sqlx::query("UPDATE multimedia_output_receipts SET uri=$2,content=NULL,delivery_lease_until=NULL WHERE id=$1")
            .bind(receipt).bind(canonical).execute(&mut **tx).await?;
    } else {
        sqlx::query("UPDATE multimedia_output_receipts SET delivery_started=false,delivery_lease_until=NULL WHERE id=$1")
            .bind(receipt).execute(&mut **tx).await?;
    }
    sqlx::query(
        "INSERT INTO multimedia_delivery_resolutions(id,receipt_id,actor_user_id,attempt_number,decision,evidence,uri)
         VALUES($1,$2,$3,$4,$5,$6,$7)",
    ).bind(Uuid::new_v4()).bind(receipt).bind(actor).bind(attempt).bind(decision).bind(evidence).bind(uri).execute(&mut **tx).await?;
    sqlx::query("UPDATE multimedia_generations SET updated_at=clock_timestamp() WHERE id=$1")
        .bind(run)
        .execute(&mut **tx)
        .await?;
    crate::core::websocket::notify(tx, "multimedia.wake", None, Value::Null).await?;
    Ok(())
}

#[cfg(target_os = "linux")]
mod attachment;

async fn verify_attachment(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    receipt: Uuid,
    uri: &str,
    state: &crate::core::http::AppState,
) -> Result<(), RepairError> {
    let encryption = state.encryption.as_deref();
    let (size, digest): (i32, Vec<u8>) = sqlx::query_as(
        "SELECT octet_length(content), sha256(content) FROM multimedia_output_receipts
        WHERE id=$1 AND octet_length(content)>0",
    )
    .bind(receipt)

    .fetch_optional(&mut **tx)
    .await?
    .ok_or(RepairError::Conflict)?;
    let digest: [u8; 32] = digest.try_into().map_err(|_| RepairError::Conflict)?;
    let scheme = uri.split_once("://").ok_or(RepairError::Conflict)?.0;
    if !matches!(scheme, "file" | "document" | "data" | "chat" | "galaris") {
        use crate::app::file_share::{console_proof, prove_connected_in};
        let proof = if scheme == "console" {
            console_proof::prove_in(tx, encryption, agent, uri, size as u64, digest).await
        } else {
            #[cfg(target_os = "linux")]
            if attachment::journal(tx, state, agent, uri, size, digest).await? {
                return Ok(());
            }
            prove_connected_in(tx, encryption, agent, uri, size as u64, digest).await
        };
        return match proof {
            Ok(true) => Ok(()),
            Ok(false) => Err(RepairError::Conflict),
            Err(console_proof::Error::Database(error)) => Err(RepairError::Database(error)),
            Err(console_proof::Error::Unavailable) => Err(RepairError::Unavailable),
        };
    }
    #[cfg(target_os = "linux")]
    {
        attachment::verify(tx, agent, uri, size, digest).await
    }
    #[cfg(not(target_os = "linux"))]
    Err(RepairError::Unavailable)
}
