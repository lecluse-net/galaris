//! Standalone Dream polling. A monitoring count request never authorizes execution.
//! Deliveries, structure repairs, Process projections and directory pages share one slot.
use crate::{
    app::{file_share::FileTraversal, signals, voice, work},
    core::{events::Fact, http::ApiError, params, params::crypto::Encryption, websocket},
};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use std::{sync::LazyLock, time::Duration};
use tokio::sync::watch;
use tokio::time::{Instant, sleep, timeout};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

mod directory;
mod process;
mod publisher;
use super::events::{Batch, Engine, queue};
use publisher::{Outcome, Snapshot};

#[cfg(test)]
#[path = "tests/scheduler/mod.rs"]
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
        timeout: Duration::from_secs_f64(limit),
        poll: Duration::from_secs_f64(read("DREAM_POLL_SECONDS").parse().unwrap_or(1.)),
    })
}

// Voice has priority. Check work only when needed and use a single statement
// snapshot, including when rechecking immediately before applying an effect.
async fn pause(db: &mut PgConnection, check_work: bool) -> Result<Option<Outcome>, sqlx::Error> {
    static ACTIVITY: LazyLock<String> = LazyLock::new(|| format!(
        "WITH activity AS MATERIALIZED (SELECT {} AS voice)
         SELECT voice, CASE WHEN NOT voice AND $1 THEN {} ELSE false END FROM activity",
        voice::HAS_ACTIVE_VOICE_CALLS, work::HAS_ACTIVE_WORK,
    ));
    let activity: (bool, bool) = sqlx::query_as(ACTIVITY.as_str()).bind(check_work).fetch_one(db).await?;
    Ok(match activity {
        (true, _) => Some(Outcome::Voice),
        (_, true) => Some(Outcome::Work),
        _ => None,
    })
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
    let recovered: Vec<(Uuid, Option<Uuid>, bool)> =
        sqlx::query_as(include_str!("scheduler/recover.sql"))
            .bind(MECHANISMS.as_slice())
            .bind(attempts)
            .fetch_all(&mut *db)
            .await?;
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
    Ok(())
}

#[derive(sqlx::FromRow)]
struct Pending {
    expired: bool,
    lease: Option<DateTime<Utc>>,
    directory_retry: bool,
    deliveries: bool,
    retries: bool,
    next_retry: Option<DateTime<Utc>>,
    scheduled: Option<DateTime<Utc>>,
    files: bool,
}

impl Pending {
    // Skip empty claim statements and registry expansion. Every candidate
    // still goes through its original owner, admission and locking checks.
    async fn read(db: &mut PgConnection, attempts: i32) -> Result<Self, sqlx::Error> {
        static ADMISSION: LazyLock<String> = LazyLock::new(|| format!(
            include_str!("scheduler/pending.sql"),
            due = FileTraversal::DUE,
        ));
        sqlx::query_as(ADMISSION.as_str())
            .bind(MECHANISMS.as_slice())
            .bind(attempts)
            .fetch_one(db)
            .await
    }
}

async fn claim(
    db: &mut PgConnection,
    config: &Settings,
    pending: &Pending,
    process_first: bool,
) -> Result<Option<Claim>, sqlx::Error> {
    let token = Uuid::new_v4();
    // Both legacy maintenance scans run at background priority. They only
    // discover new subjects once the explicit queue has no ready delivery.
    if pending.deliveries
        && let Some(delivery) = queue::claim(db, token, config.lease).await?
    {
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
    if pending.retries
        && let Some(row) = sqlx::query_as::<_, Claim>(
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
        .await?
    {
        return Ok(Some(row));
    }
    if process_first && let Some(row) = process::claim(db, token, config.lease).await? {
        return Ok(Some(row));
    }
    if let Some(row) = sqlx::query_as::<_, Claim>(include_str!("scheduler/structure.sql"))
        .bind(KEY)
        .bind(token)
        .bind(config.lease)
        .fetch_optional(&mut *db)
        .await?
    {
        return Ok(Some(row));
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
    if !settings(tx).await?.enabled || pause(tx, true).await?.is_some() {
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
    if pause(tx, row.directory.is_some()).await?.is_some() {
        return Ok(false);
    }
    let result = sqlx::query(
        "UPDATE public.dream_receipts SET status='success',result_count=$3,
     prepared_payload=$4,lease_token=NULL,lease_owner=NULL,lease_expires_at=NULL,
     updated_at=clock_timestamp(),last_error=NULL
     WHERE id=$1 AND lease_token=$2 AND status='running'",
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
) -> Result<(Option<Claim>, Outcome, Option<DateTime<Utc>>), sqlx::Error> {
    if !sqlx::query_scalar::<_, bool>(
        "SELECT pg_try_advisory_xact_lock(hashtextextended('galaris:dream:scheduler',0))",
    )
    .fetch_one(&mut **tx)
    .await?
    {
        return Ok((None, Outcome::Busy, None));
    }
    let mut pending = Pending::read(tx, config.attempts).await?;
    if pending.expired {
        recover(tx, config.attempts, batch).await?;
        // Recovery can make a previously leased subject eligible now.
        pending = Pending::read(tx, config.attempts).await?;
    }
    if pending.directory_retry {
        directory::retire(tx).await?;
    }
    if !config.enabled {
        return Ok((None, Outcome::Disabled, pending.lease));
    }
    if let Some(reason) = pause(tx, true).await? {
        return Ok((None, reason, pending.lease));
    }
    runtime.send_modify(Snapshot::claiming);
    if pending.lease.is_some() {
        return Ok((None, Outcome::Busy, pending.lease));
    }
    let process_first = runtime.borrow().process_first();
    let row = match claim(tx, config, &pending, process_first).await? {
        Some(row) => Some(row),
        None if pending.files => directory::claim(tx, config, batch).await?,
        None => None,
    };
    // Delivering a rule must never produce a fresh run for that same rule.
    if let Some(claim) = &row && claim.delivery.is_none() {
        batch.run_fact(Fact::DreamRunClaimed, claim.lease_token, claim.id);
    }
    if row.is_some() {
        return Ok((row, Outcome::Complete, None));
    }
    let delivery = match pending.scheduled {
        Some(at) => queue::next_delivery(tx, at).await?,
        None => None,
    };
    // SKIP LOCKED is not proof of completion. Older workers can also
    // release a row or change its deadline without publishing a notice.
    let contended = (pending.deliveries || pending.files || pending.retries || pending.expired)
        .then(|| Utc::now() + chrono::Duration::seconds(15));
    let next = [pending.next_retry, delivery, contended].into_iter().flatten().min();
    Ok((None, Outcome::Empty, next))
}

// Older producers can still change a pause flag, end a call or finish work
// without a notice. While paused, notice this within the previous idle bound.
// On an empty queue, use the listener's recovery scan and the daily UTC change
// of the document/folder identity. Standalone workers keep their old backoff.
fn next_wait(
    outcome: Outcome,
    poll: Duration,
    empty_cycles: u32,
    online: bool,
    now: DateTime<Utc>,
    next: Option<DateTime<Utc>>,
) -> Duration {
    let fallback = match outcome {
        Outcome::Empty if online => {
            let midnight = (now.date_naive() + chrono::Days::new(1)).and_time(chrono::NaiveTime::MIN);
            Duration::from_secs(300).max(poll)
                .min((midnight.and_utc() - now).to_std().unwrap_or_default())
        }
        Outcome::Empty => (poll * (1u32 << empty_cycles)).min(poll.max(Duration::from_secs(15))),
        Outcome::Disabled | Outcome::Voice | Outcome::Work if online => {
            poll.max(Duration::from_secs(8))
        }
        _ => poll,
    };
    next.map_or(fallback, |at| fallback.min((at - now).to_std().unwrap_or_default()))
}

async fn extend_claim(
    db: impl sqlx::PgExecutor<'_>,
    id: Uuid,
    token: Uuid,
    delivery: bool,
    seconds: i32,
) -> Result<bool, sqlx::Error> {
    let statement = if delivery {
        "UPDATE public.dream_event_deliveries SET lease_expires_at=clock_timestamp()+make_interval(secs=>$3::integer)
         WHERE id=(SELECT id FROM public.dream_event_deliveries WHERE id=$1 AND lease_token=$2
                   AND status='running' AND lease_expires_at>clock_timestamp() FOR UPDATE SKIP LOCKED)"
    } else {
        "UPDATE public.dream_receipts SET lease_expires_at=clock_timestamp()+make_interval(secs=>$3::integer)
         WHERE id=(SELECT id FROM public.dream_receipts WHERE id=$1 AND lease_token=$2
                   AND status='running' AND lease_expires_at>clock_timestamp() FOR UPDATE SKIP LOCKED)"
    };
    Ok(sqlx::query(statement)
        .bind(id)
        .bind(token)
        .bind(seconds)
        .execute(db)
        .await?
        .rows_affected()
        == 1)
}

/// Preparation can involve live catalogue reads before acquiring the
/// exclusive effect lock. Keep the existing lease alive independently
/// of the user-configured operation deadline. Never reclaim a lost lease.
async fn renew_claim(pool: &PgPool, id: Uuid, token: Uuid, delivery: bool, seconds: i32) {
    loop {
        sleep(Duration::from_secs(seconds as u64) / 2).await;
        if let Err(error) = extend_claim(pool, id, token, delivery, seconds).await {
            tracing::warn!(sqlstate = ?error.as_database_error().and_then(|e| e.code()),
                "Could not renew Dream claim");
        }
    }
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
    let config = settings(&mut tx).await?;
    let batch = || Batch::new(Some(axum::Extension(events.clone())));
    let mut admission = batch();
    let (row, outcome, deadline) = tokio::select! {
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
        let renew = renew_claim(
            pool,
            row.id,
            row.lease_token,
            row.delivery.is_some(),
            config.lease,
        );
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
          _=renew=>None,
          result=timeout(config.timeout,operation)=> match result {
            Ok(Ok(true))=>return Ok((config.poll,Outcome::Complete)),
            Ok(Ok(false))=>None,
            Ok(Err(_))=>Some("ApplicationError"),
            Err(_)=>Some("ClaimTimeout"),
          }
        };
        let mut tx = pool.begin().await?;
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
    let delay = next_wait(outcome, config.poll, empty_cycles, signals::online(), Utc::now(), deadline);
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
    // Both subscriptions must exist before discovery. The shared listener
    // also wakes these cursors after disconnect and after LISTEN reconnects.
    let mut changes = signals::DREAM.clock(Duration::from_secs(300));
    let mut work = signals::WORK_RESULT.clock(Duration::from_secs(300));
    changes.tick().await;
    work.tick().await;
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
        let interruptible = !matches!(outcome, Outcome::Complete | Outcome::Failed(_));
        if outcome == Outcome::Work {
            work.not_before(Instant::now() + Duration::from_secs(1));
        }
        tokio::select! {
            _ = shutdown.cancelled() => break,
            _ = sleep(delay) => {},
            _ = events.notified(), if interruptible => empty_cycles = 0,
            _ = changes.tick(), if interruptible => empty_cycles = 0,
            _ = work.tick(), if outcome == Outcome::Work => empty_cycles = 0,
        }
    }
    events.observe_slot(None);
    runtime.send_modify(Snapshot::stop);
}
