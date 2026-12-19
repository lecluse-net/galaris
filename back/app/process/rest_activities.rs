//! Resume one durable REST intent at a time per occurrence. Services owns
//! the network operation. Only a committed transition to started may send.
use super::{legacy_graph, scheduled_admission};
use crate::{app::services::rest, core::params::crypto::Encryption};
use serde_json::{Value, json};
use sqlx::{Acquire, FromRow, PgConnection, PgPool, Postgres, Transaction};
use std::{sync::Arc, time::Duration};
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

mod dispatch;
mod integration;
pub(super) use integration::valid_path;
mod request;
pub(super) use request::intent;
#[cfg(test)]
mod tests;

type Tx<'a> = Transaction<'a, Postgres>;

pub(crate) async fn serve(pool: PgPool, shutdown: CancellationToken, key: Option<Arc<Encryption>>) {
    let mut timer = crate::app::signals::PROCESS.clock(Duration::from_secs(3));
    let mut tasks = tokio::task::JoinSet::new();
    let mut cursor = None;
    loop {
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => return,
            Some(done)=tasks.join_next(),if !tasks.is_empty()=>{
                timer.retry();
                if !matches!(done,Ok(Ok(()))){tracing::warn!("Process REST activity interrupted");}
                continue
            }
            _ = timer.tick() => {}
        }
        let slots = 4 - tasks.len();
        if slots == 0 {
            continue;
        }
        let Ok(Ok(ids)) = timeout(Duration::from_secs(5), discover(&pool, cursor, slots)).await
        else {
            timer.retry();
            tracing::warn!("Process REST reservation recovery failed");
            continue;
        };
        // A crash can leave an in-flight REST intent without a live task.
        // Recover at its persisted lease boundary without resending the call.
        timer.deadline(sqlx::query_scalar(
            "SELECT min(greatest(
                CASE WHEN pg_input_is_valid(a.receipt->>'lease_until','timestamptz')
                     THEN (a.receipt->>'lease_until')::timestamptz END,
                CASE WHEN pg_input_is_valid(r.engine_metadata#>>'{native,lease_until}','timestamptz')
                     THEN (r.engine_metadata#>>'{native,lease_until}')::timestamptz END))
             FROM process_node_attempts a JOIN process_node_runs n ON n.id=a.node_run_id
             JOIN process_runs r ON r.id=n.run_id
             WHERE r.engine_code='galaris' AND r.deleted_at IS NULL
               AND r.status IN ('running','waiting','paused','cancelling')
               AND n.status IN ('waiting','cancelling','cancelled')
               AND a.status IN ('rest_ready','claiming','started')
               AND a.work_id IS NULL AND a.child_run_id IS NULL
               AND (a.receipt ? 'lease_until' OR r.engine_metadata#>>'{native,lease_until}' IS NOT NULL)"
        ).fetch_one(&pool).await);
        cursor = if ids.len() == slots {
            ids.last().copied()
        } else {
            None
        };
        for (_, id) in ids {
            if shutdown.is_cancelled() {
                return;
            }
            let pool = pool.clone();
            let key = key.clone();
            tasks.spawn(async move { step(&pool, id, key.as_deref()).await });
        }
    }
}

type Position = (chrono::DateTime<chrono::Utc>, Uuid);
async fn discover(
    pool: &PgPool,
    cursor: Option<Position>,
    slots: usize,
) -> Result<Vec<Position>, sqlx::Error> {
    let mut db = pool.acquire().await?;
    recover(&mut db, None).await?;
    page(&mut db, cursor, slots, None).await
}

async fn page(
    db: &mut PgConnection,
    cursor: Option<Position>,
    slots: usize,
    run: Option<Uuid>,
) -> Result<Vec<Position>, sqlx::Error> {
    sqlx::query_as(&format!(
        "SELECT a.created_at,a.id {SCOPE}
         AND ($1::timestamptz IS NULL OR (a.created_at,a.id)>($1,$2))
         AND ($4::uuid IS NULL OR r.id=$4) ORDER BY a.created_at,a.id LIMIT $3"
    ))
    .bind(cursor.map(|v| v.0))
    .bind(cursor.map(|v| v.1))
    .bind(slots as i64)
    .bind(run)
    .fetch_all(db)
    .await
}

const SCOPE: &str = include_str!("rest_activities/scope.sql");

pub(super) async fn discoverable(db:&mut PgConnection, attempt:Uuid)->Result<bool,sqlx::Error>{
    sqlx::query_scalar(&format!("SELECT EXISTS (SELECT 1 {SCOPE} AND a.id=$1 AND octet_length(a.input::text)<=2000000)"))
        .bind(attempt).fetch_one(db).await
}

#[derive(FromRow)]
struct Activity {
    attempt: Uuid,
    run: Uuid,
    node: Uuid,
    node_key: String,
    status: String,
    receipt: Value,
    input: Value,
    snapshot: Value,
    context: Value,
    data: Value,
    state: Value,
    agent: i32,
    definition: i32,
    requester: Option<i32>,
    stopping: bool,
}

impl Activity {
    fn graph(&self) -> &Value {
        &self.snapshot["definition"]["graph"]
    }
    fn activity(&self) -> Option<&Value> {
        self.graph()["nodes"]
            .as_array()?
            .iter()
            .find(|n| n["id"] == self.node_key && n["kind"] == "rest")
    }
}

pub(super) async fn step(pool: &PgPool, id: Uuid, key: Option<&Encryption>) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    let request = advance(&mut tx, id, key).await?;
    tx.commit().await?;
    if let Some(request) = request {
        request.execute(pool).await?;
    }
    Ok(())
}

async fn lock(tx: &mut Tx<'_>, id: Uuid) -> Result<Option<Activity>, sqlx::Error> {
    sqlx::query_as::<_,Activity>(&format!(
        "SELECT a.id AS attempt,r.id AS run,n.id AS node,n.node_key,a.status,coalesce(a.receipt,'null'::jsonb) AS receipt,
          r.launch_snapshot AS snapshot,n.context,r.data,r.execution_state AS state,
          CASE WHEN coalesce(octet_length(a.input::text),0)<=2000000 THEN coalesce(a.input,'{{}}'::jsonb) ELSE 'null'::jsonb END AS input,
          r.launcher_agent_id AS agent,r.process_id AS definition,r.requester_user_id AS requester,
          (r.status='cancelling' OR n.status='cancelling' OR r.engine_metadata#>>'{{native,status}}'='cancelling'
            OR r.engine_metadata#>>'{{native,cancel_requested}}'='true') IS TRUE AS stopping
          {SCOPE} AND a.id=$1 FOR UPDATE OF r,n,a SKIP LOCKED"))
       .bind(id).fetch_optional(&mut **tx).await
}

pub(super) async fn accepts_start(tx:&mut Tx<'_>, id:Uuid) -> Result<bool,sqlx::Error> {
    let Some(row) = lock(tx,id).await? else { return Ok(false); };
    Ok(row.activity().is_some_and(|node| integration::supported(&row,node))
        && legacy_graph::eligible(tx,row.run,id).await?)
}

async fn advance(
    tx: &mut Tx<'_>,
    id: Uuid,
    key: Option<&Encryption>,
) -> Result<Option<dispatch::SendOnce>, sqlx::Error> {
    let Some(row)=lock(tx,id).await? else{return Ok(None)};
    let mut nested = tx.begin().await?;
    match handle(&mut nested, &row, key).await? {
        Ok(next) => {
            nested.commit().await?;
            Ok(next)
        }
        Err(reason) => {
            nested.rollback().await?;
            scheduled_admission::event(
                tx,
                row.run,
                &format!("rest:deferred:{}:{}", row.attempt, row.status),
                "native",
                "rest.activity.deferred",
                json!({"attempt_id":row.attempt,"reason":reason}),
            )
            .await?;
            Ok(None)
        }
    }
}

type Transition = Result<Result<Option<dispatch::SendOnce>, &'static str>, sqlx::Error>;

async fn handle(tx: &mut Tx<'_>, row: &Activity, key: Option<&Encryption>) -> Transition {
    use integration::ResultKind::*;
    let Some(node) = row.activity() else {
        return Ok(Err("unsupported_rest_node"));
    };
    let error = match row.status.as_str() {
        "started" => Some("effect_outcome_unknown"),
        _ if row.stopping => None,
        "cancelled" => return Ok(Err("missing_cancellation")),
        "failed" => Some("node_failed"),
        "rest_ready" => return dispatch::prepare(tx, row, node, key).await,
        "completed" | "returned" => match integration::project(row, node) {
            Unsupported => return Ok(Err("unsupported_rest_mapping")),
            Failed(code) => Some(code),
            Apply(patch, hash) => {
                integration::apply(tx, row, &patch, Some(&hash)).await?;
                None
            }
            AlreadyApplied(patch) => {
                integration::apply(tx, row, &patch, None).await?;
                None
            }
        },
        _ => return Ok(Err("unsupported_rest_status")),
    };
    if !legacy_graph::finish(tx, row.run, row.attempt, error).await? {
        return Ok(Err("unsupported_rest_continuation"));
    }
    Ok(Ok(None))
}

// One statement fences the Python settle_claim transition on the same run and
// attempt. Clearing the old worker token also fences a late worker result.
// A started attempt is an uncertainty barrier even beyond its deadline.
async fn recover(db: &mut PgConnection, run: Option<Uuid>) -> Result<u64, sqlx::Error> {
    Ok(sqlx::query(include_str!("rest_activities/recover.sql"))
        .bind(run)
        .execute(db)
        .await?
        .rows_affected())
}
