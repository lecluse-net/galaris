//! HTTP-owned fixed-assignee user tasks and human gateways. The wait is
//! durable even if Chat is unavailable, and a response wakes only its token.
use crate::app::process::persistence::human_requests as statements;
use super::{
    execution_plan::{HumanDecision, Plan},
    native_launch,
    realtime::{self, Status},
    scheduled_admission::PROFILE,
};
use serde_json::{Value, json};
use sqlx::{Acquire, PgConnection, PgPool, Postgres, Transaction};
use std::time::Duration;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

mod delivery;
type Tx<'a> = Transaction<'a, Postgres>;

pub(super) async fn arm(
    db: &mut PgConnection,
    run: Uuid,
    node: Uuid,
    spec: HumanDecision<'_>,
) -> Result<(), sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        statements::ARM_INSERT_NODE_ATTEMPTS,
    )
    .bind(id)
    .bind(node)
    .bind(spec.prompt)
    .bind(Value::Object(spec.inputs))
    .bind(json!({"native_human":id,"human_user_id":spec.assigned_user_id,
        "human_title":spec.title,"human_question_text":spec.prompt}))
    .bind(run)
    .execute(&mut *db)
    .await?;
    realtime::updated(db, run, Status::Running).await
}

pub(super) async fn wake(tx: &mut Tx<'_>, run: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query(statements::WAKE_UPDATE_RUNS)
        .bind(run).execute(&mut **tx).await?;
    realtime::updated(tx, run, Status::Running).await
}

pub(super) async fn current(
    tx: &mut Tx<'_>,
    id: Uuid,
    agent: i32,
    user: i32,
    binary: bool,
) -> Result<bool, sqlx::Error> {
    let Some((run,snapshot,key,data,room)) = sqlx::query_as::<_,(Uuid,Value,String,Value,Option<String>)>(
        statements::CURRENT_SELECT_NODE_ATTEMPTS)
        .bind(id).bind(agent).bind(user).bind(PROFILE).fetch_optional(&mut **tx).await? else{return Ok(false)};
    if !super::capabilities::answers::PENDING.emit((&mut *tx, id, agent, user, binary, run, room))
        .await.map_err(super::capabilities::unavailable)?? { return Ok(false); }
    let valid = native_launch::interactive(&snapshot) && Plan::in_run(&snapshot,run,agent).is_some_and(|p| {
        p.human_decision(&key, &data)
            .is_some_and(|h| h.assigned_user_id == user && h.binary == binary)
    });
    Ok(valid && native_launch::still_allowed(tx, run, &snapshot, true).await?)
}

pub async fn answer_decision(
    tx: &mut Tx<'_>,
    interaction: Uuid,
    agent: i32,
    user: i32,
    decision: bool,
) -> Result<bool, sqlx::Error> {
    if !current(tx, interaction, agent, user, true).await? {
        return Ok(false);
    }
    let run: Uuid = sqlx::query_scalar(
        statements::ANSWER_DECISION_UPDATE_NODE_ATTEMPTS,
    )
    .bind(interaction)
    .bind(json!({"decision":{"type":"bool","value":decision}}))
    .fetch_one(&mut **tx)
    .await?;
    wake(tx, run).await?;
    Ok(true)
}

pub(super) async fn receipt(
    db: &mut PgConnection,
    node: Uuid,
    spec: &HumanDecision<'_>,
) -> Result<Option<Value>, sqlx::Error> {
    let row: Option<(Uuid, Uuid, Value)> = sqlx::query_as(statements::RECEIPT_SELECT_NODE_RUNS)
        .bind(node).fetch_optional(&mut *db).await?;
    let Some((id, run, result)) = row else { return Ok(None); };
    let resolution = super::capabilities::answers::RESOLUTION.emit((db, id, spec.assigned_user_id, spec.binary, run))
        .await.map_err(super::capabilities::unavailable)??;
    Ok(resolution.and_then(|resolution| {
        if spec.binary {
            let value = result["decision"]["value"].as_bool()?;
            (result == json!({"decision":{"type":"bool","value":value}})
                && resolution["option_id"] == value.to_string())
            .then_some(result)
        } else {
            (resolution["data"] == result).then_some(result)
        }
    }))
}

pub async fn serve(pool: PgPool, shutdown: CancellationToken) {
    let mut timer = crate::app::signals::HUMAN.clock(Duration::from_secs(1));
    loop {
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => return,
            _ = timer.tick() => {}
        }
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => return,
            result = batch(&pool, None) => match result {
                Ok(Some(delay)) => timer.after(delay),
                Ok(None) => {}
                _ => {
                    timer.retry();
                    tracing::warn!("Process human request batch interrupted");
                }
            }
        }
    }
}

pub(super) async fn batch(
    pool: &PgPool,
    only: Option<Uuid>,
) -> Result<Option<Duration>, sqlx::Error> {
    let (withdraw, send) = delivery::plan(pool, only).await?;
    let mut next = None;
    for (close, due) in [(true, withdraw), (false, send)] {
        let Some(seconds) = due else { continue };
        let delay = Duration::from_secs_f64(seconds.clamp(1.0, 300.0));
        next = Some(delay.min(next.unwrap_or(delay)));
        if seconds > 0.0 {
            continue;
        }
        let mut tx = pool.begin().await?;
        let mut deferred = Vec::new();
        for entry in delivery::claim(&mut tx, only, close).await? {
            let mut effect = tx.begin().await?;
            match entry.apply(&mut effect, close).await {
                Ok(true) => effect.commit().await?,
                outcome => {
                    effect.rollback().await?;
                    if outcome.is_err() {
                        tracing::warn!("Process human request deferred");
                    }
                    deferred.push(entry.node);
                }
            }
        }
        // A missing or busy interaction must not occupy a withdrawal slot
        // on every pass and starve other cancellations. Keep the retry
        // durable so another owner also respects the same deadline.
        if !deferred.is_empty() {
            sqlx::query(statements::BATCH_UPDATE_NODE_RUNS)
                .bind(&deferred).execute(&mut *tx).await?;
        }
        tx.commit().await?;
    }
    // A sibling may have held a matching row. Check partial pages, deferred
    // writes and skipped rows without waiting for another notification.
    Ok(next)
}
