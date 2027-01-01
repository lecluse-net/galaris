//! Resume one durable REST intent at a time per occurrence. Services owns
//! the network operation. Only a committed transition to started may send.
use super::scheduled_admission;
use crate::{
    app::process::capabilities::rest,
    core::{health::rollout, crypto::Encryption},
};
use serde_json::{Value, json};
use sqlx::{Acquire, FromRow, PgConnection, PgPool, Postgres, Transaction};
use std::{collections::HashMap, sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

mod dispatch;
mod integration;
pub(super) mod scheduled;
pub(super) use scheduled::valid_config;
mod request;
pub(super) async fn preflight(
    tx: &mut Tx<'_>,
    key: Option<&Encryption>,
    launcher: i32,
    graph: &Value,
    input: &serde_json::Map<String, Value>,
    checkpoint: Option<&Value>,
) -> Result<(), crate::core::http::ApiError> {
    use crate::core::http::ApiError;
    use axum::http::StatusCode;
    let Some(path) = super::scheduled_run_router::retry::linear_path(graph) else {
        return Ok(());
    };
    let task = match checkpoint {
        Some(saved) => path.iter().copied().find(|node| node["id"] == saved["node_key"]),
        None => path.get(1).copied(),
    };
    let Some(task) = task.filter(|node| node["kind"] == "rest"
        && node["config"]["preprocess"].is_null()
        && node["config"]["postprocess"].is_null()
        && node["multi_instance"].is_null() && node["standard_loop"].is_null()
        && (node["config"]["actor"].is_null() || node["config"]["actor"] == "_launching_agent")
        && graph["execution_agent_id"].is_null() && graph["io_specification"].is_null()
        && graph["actors"].as_array().is_none_or(Vec::is_empty)
        && !graph["variables"].as_array().is_some_and(|vars| vars.iter().any(|v|
            matches!(v["type"].as_str(), Some("File" | "Document"))))
        && path[1..path.len()-1].iter().all(|n| matches!(n["kind"].as_str(), Some("rest" | "task"))))
    else { return Ok(()); };
    let invalid = || ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Unsupported Process REST activity");
    let data = checkpoint.and_then(|saved| saved["data"].as_object()).unwrap_or(input);
    let (_, request) = request::intent(task, data).ok_or_else(invalid)?;
    let target = task["config"]["service_code"].as_str().ok_or_else(invalid)?;
    // Validate without sending. The dispatcher obtains fresh authorization at execution.
    let _prepared = rest::prepare(tx, key, launcher, target, &request).await.map_err(|error| match error {
        rest::Error::Storage(error) => ApiError::from(error),
        rest::Error::Denied => ApiError::new(StatusCode::FORBIDDEN, "Process REST access denied"),
        rest::Error::Rejected | rest::Error::Unknown => invalid(),
    })?;
    Ok(())
}
#[cfg(all(test, galaris_server))]
#[path = "tests/rest_activities/mod.rs"]
mod tests;

type Tx<'a> = Transaction<'a, Postgres>;

pub(super) async fn wake(db: &mut PgConnection) -> Result<(), sqlx::Error> {
    crate::core::websocket::notify(db, "process.rest", None, Value::Null).await
}

pub async fn serve(pool: PgPool, shutdown: CancellationToken, key: Option<Arc<Encryption>>) {
    let mut timer = crate::app::signals::PROCESS_REST.clock(Duration::from_secs(3));
    let mut tasks = tokio::task::JoinSet::<Result<(), sqlx::Error>>::new();
    let mut active = HashMap::new();
    let mut cursor = None;
    let mut scan = false;
    loop {
        let reservation = tokio::select! {
            biased;
            _ = shutdown.cancelled() => break,
            Some(done) = tasks.join_next_with_id(), if !tasks.is_empty() => {
                let task = match done {
                    Ok((task, Ok(()))) => task,
                    Ok((task, Err(error))) => {
                        tracing::warn!(%error, "Process REST activity failed");
                        task
                    }
                    Err(error) => {
                        tracing::warn!(%error, "Process REST activity interrupted");
                        error.id()
                    }
                };
                active.remove(&task);
                if !scan {
                    timer.retry();
                }
                continue;
            }
            // Keep the pending wake while the gate is closed, even if a
            // completed transport wins this select and releases its receipt.
            _ = timer.tick(), if !scan && tasks.len() < 4 => {
                scan = true;
                continue;
            }
            permit = rollout::admitted(), if scan => permit,
        };
        scan = false;
        let slots = 4 - tasks.len();
        let owned = active.values().copied().collect::<Vec<_>>();
        let discovery = tokio::select! {
            biased;
            _ = shutdown.cancelled() => break,
            result = discover(&pool,cursor,slots,&owned) => result,
        };
        let Ok((ids, deadline)) = discovery else {
            timer.retry();
            tracing::warn!("Process REST reservation recovery failed");
            continue;
        };
        drop(reservation);
        timer.deadline(Ok(deadline));
        let full = ids.len() == slots;
        if !full {
            cursor = None;
        }
        for position in ids {
            if shutdown.is_cancelled() { break; }
            // Never wait for another permit while holding one. If a drain
            // interrupted the page, resume after the last admitted attempt.
            let Some(permit) = rollout::enter() else {
                scan = true;
                break;
            };
            let id = position.id;
            if full {
                cursor = Some(position);
            }
            let pool = pool.clone();
            let key = key.clone();
            let task = tasks.spawn(async move {
                let _permit = permit;
                step(&pool, id, key.as_deref()).await
            });
            active.insert(task.id(), id);
        }
    }
    // A started request may already have reached its provider. Give its
    // receipt the supervisor's shutdown grace period before lease recovery.
    while let Some(done) = tasks.join_next().await {
        if !matches!(done, Ok(Ok(()))) {
            tracing::warn!("Process REST activity interrupted during shutdown");
        }
    }
}

type Deadline = Option<chrono::DateTime<chrono::Utc>>;

#[derive(Clone, Copy, FromRow)]
struct Position {
    created_at: chrono::DateTime<chrono::Utc>,
    id: Uuid,
    through: chrono::DateTime<chrono::Utc>,
}

async fn discover(
    pool: &PgPool,
    cursor: Option<Position>,
    slots: usize,
    active: &[Uuid],
) -> Result<(Vec<Position>, Deadline), sqlx::Error> {
    let mut db = pool.acquire().await?;
    let deadline = recover(&mut db, None).await?;
    let ids = page(&mut db, cursor, slots, None, active).await?;
    Ok((ids, deadline))
}

async fn page(
    db: &mut PgConnection,
    mut cursor: Option<Position>,
    slots: usize,
    run: Option<Uuid>,
    active: &[Uuid],
) -> Result<Vec<Position>, sqlx::Error> {
    // Freeze a database time boundary for each pass. New arrivals cannot
    // keep the cursor moving forever past receipts returned behind it.
    let sql = format!(
        "SELECT a.created_at,a.id,coalesce($6::timestamptz,statement_timestamp()) AS through {SCOPE}
         AND ($1::timestamptz IS NULL OR ((a.created_at,a.id)>($1,$2) AND a.created_at<=$6))
         AND ($4::uuid IS NULL OR r.id=$4) AND NOT a.id=ANY($5::uuid[])
         ORDER BY a.created_at,a.id LIMIT $3"
    );
    loop {
        let ids = sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(cursor.map(|v| v.created_at))
            .bind(cursor.map(|v| v.id))
            .bind(slots as i64)
            .bind(run)
            .bind(active)
            .bind(cursor.map(|v| v.through))
            .fetch_all(&mut *db)
            .await?;
        // A whole page of receipts can arrive in one wake, all at or before
        // the cursor. Wrap once before deciding the queue is empty.
        if !ids.is_empty() || cursor.take().is_none() {
            return Ok(ids);
        }
    }
}

const SCOPE: &str = include_str!("rest_activities/scope.sql");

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
    requester: Option<i32>,
    stopping: bool,
}

impl Activity {
    fn graph(&self) -> &Value {
        &self.snapshot["definition"]["graph"]
    }
    fn activity(&self) -> Option<&Value> {
        super::execution_plan::iteration::activity(self.graph(), &self.node_key)
            .filter(|node| node["kind"] == "rest")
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
    sqlx::query_as::<_,Activity>(sqlx::AssertSqlSafe(format!(
        "SELECT a.id AS attempt,r.id AS run,n.id AS node,n.node_key,a.status,coalesce(a.receipt,'null'::jsonb) AS receipt,
          r.launch_snapshot AS snapshot,n.context,r.data,r.execution_state AS state,
          coalesce(a.input,'{{}}'::jsonb) AS input,
          r.launcher_agent_id AS agent,r.requester_user_id AS requester,
          (r.status='cancelling' OR n.status='cancelling' OR r.engine_metadata#>>'{{native,status}}'='cancelling'
            OR r.engine_metadata#>>'{{native,cancel_requested}}'='true') IS TRUE AS stopping
          {SCOPE} AND a.id=$1 FOR UPDATE OF r,n,a SKIP LOCKED")))
       .bind(id).fetch_optional(&mut **tx).await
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
    let Some(node) = row.activity() else {
        return Ok(Err("unsupported_rest_node"));
    };
    if row.status == "started" {
        // An expired send must never be attempted again, even if a process
        // is resumed after its server was lost.
        sqlx::query("UPDATE public.process_node_runs SET context=context||'{\"rest_uncertain\":true}'::jsonb WHERE id=$1")
            .bind(row.node).execute(&mut **tx).await?;
        scheduled::notify(tx, row.run).await?;
        return Ok(Ok(None));
    }
    if row.stopping {
        return Ok(Ok(None));
    }
    dispatch::prepare(tx, row, node, key).await
}

async fn recover(db: &mut PgConnection, run: Option<Uuid>) -> Result<Deadline, sqlx::Error> {
    sqlx::query_scalar(include_str!("rest_activities/recover.sql"))
        .bind(run)
        .fetch_one(db)
        .await
}
