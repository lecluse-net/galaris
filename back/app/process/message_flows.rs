//! Deliver already staged BPMN Message Flows. Claim, wake (or start), and
//! acknowledge in one transaction. Never guess a recipient after ambiguity.
use crate::app::process::persistence::message_flows as statements;
use super::{run_events::Signal, scheduled_admission::Error, signal_deliveries, signal_starts};
use chrono::Utc;
use serde_json::{Value, json};
use sqlx::{Acquire, FromRow, PgPool, Postgres, Transaction};
use tokio::time::Duration;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

mod route;
use route::Route;
#[cfg(all(test, galaris_server))]
#[path = "tests/message_flows/mod.rs"]
mod tests;
type Tx<'a> = Transaction<'a, Postgres>;

pub async fn serve(pool: PgPool, shutdown: CancellationToken) {
    let mut timer = crate::app::signals::DELIVERY.clock(Duration::from_secs(1));
    loop {
        tokio::select! {biased; _=shutdown.cancelled()=>return, _=timer.tick()=>{}}
        tokio::select! {biased; _=shutdown.cancelled()=>return,
            result=tick(&pool)=>{
                timer.deadline(sqlx::query_scalar(statements::SERVE_SELECT_MESSAGE_DISPATCHES).fetch_one(&pool).await);
                if result.is_err() {
                    timer.retry();
                    tracing::warn!("Process Message Flow delivery deferred");
                }
            }
        }
    }
}

async fn tick(pool: &PgPool) -> Result<(), sqlx::Error> {
    for _ in 0..16 {
        if !attempt(pool, None).await? {
            break;
        }
    }
    Ok(())
}

#[derive(FromRow)]
struct Dispatch {
    id: Uuid,
    route: Value,
    correlation: Option<String>,
    payload: Option<Value>,
    source_occurrence_id: Uuid,
}

#[derive(FromRow)]
struct Sender {
    id: Uuid,
    process_id: i32,
    launcher_agent_id: i32,
    requester_user_id: Option<i32>,
    owner_user_id: Option<i32>,
    agent_id: Option<i32>,
}

enum Receipt {
    Wake(Uuid),
    Start(Uuid),
}

async fn attempt(pool: &PgPool, selected: Option<Uuid>) -> Result<bool, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let Some(dispatch)=sqlx::query_as::<_,Dispatch>(
        statements::ATTEMPT_SELECT_MESSAGE_DISPATCHES
    ).bind(selected).fetch_optional(&mut *tx).await? else {tx.commit().await?;return Ok(false)};
    let id = dispatch.id;
    let mut savepoint = tx.begin().await?;
    let result = Box::pin(deliver(&mut savepoint, dispatch)).await;
    if let Ok(Some(receipt)) = result {
        savepoint.commit().await?;
        let (occurrence, run) = match receipt {
            Receipt::Wake(id) => (Some(id), None),
            Receipt::Start(id) => (None, Some(id)),
        };
        sqlx::query(
            statements::ATTEMPT_UPDATE_MESSAGE_DISPATCHES,
        )
        .bind(id)
        .bind(occurrence)
        .bind(run)
        .execute(&mut *tx)
        .await?;
    } else {
        if let Err(error) = result {
            let code = error.as_database_error().and_then(|e| e.code());
            tracing::warn!(%id,sqlstate=code.as_deref().unwrap_or("unknown"),"Message Flow delivery rolled back");
        }
        savepoint.rollback().await?;
        sqlx::query(
            statements::ATTEMPT_UPDATE_MESSAGE_DISPATCHES_2,
        )
        .bind(id)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(true)
}

async fn deliver(tx: &mut Tx<'_>, dispatch: Dispatch) -> Result<Option<Receipt>, sqlx::Error> {
    let Ok(route) = serde_json::from_value::<Route>(dispatch.route.clone()) else {
        return Ok(None);
    };
    let signal = serde_json::from_value::<Signal>(
        json!({"event_id":dispatch.id,"message_ref":route.message_ref,
        "correlation":dispatch.correlation,"payload":dispatch.payload}),
    )
    .ok()
    .and_then(|s| s.canonical().ok());
    let Some(signal) = signal else {
        return Ok(None);
    };
    let Some(sender)=sqlx::query_as::<_,Sender>(
        statements::DELIVER_SELECT_NODE_RUNS
    ).bind(dispatch.source_occurrence_id).fetch_optional(&mut **tx).await? else {return Ok(None)};
    if route.instantiates {
        return start(tx, &sender, &route, dispatch.route, signal, dispatch.id).await;
    }
    let mut expected = json!({"message_ref":route.message_ref,"correlation":signal["correlation"]});
    let nodes = if route.waiting_targets.is_empty() {
        expected["node_key"] = json!(route.target_node);
        std::slice::from_ref(&route.target_node)
    } else {
        &route.waiting_targets
    };
    let ids:Vec<Uuid>=sqlx::query_scalar(
        statements::DELIVER_SELECT_RUNS
    ).bind(sender.id).bind(sender.launcher_agent_id).bind(sender.requester_user_id)
        .bind(sender.owner_user_id).bind(sender.agent_id).bind(json!([expected]))
        .bind(!route.waiting_targets.is_empty()).bind(json!([{"wait":expected}]))
        .fetch_all(&mut **tx).await?;
    let mut selected = None;
    let at = Utc::now();
    for run in ids {
        let row:Option<(String,Option<Value>)>=sqlx::query_as(
            statements::DELIVER_SELECT_RUNS_2
        ).bind(run).fetch_optional(&mut **tx).await?;
        let Some((xml, participant)) = row else {
            continue;
        };
        if !route.matches(&xml, participant.as_ref()) {
            continue;
        }
        if !route.waiting_targets.is_empty() {
            match signal_deliveries::matching_signal_waits(tx, run, &signal, nodes, at).await? {
                0 => continue,
                1 => {}
                _ => return Ok(None),
            }
        }
        if selected.replace(run).is_some() {
            return Ok(None);
        }
    }
    let Some(run) = selected else { return Ok(None) };
    Ok(signal_deliveries::accept_signal(tx, run, &signal, nodes)
        .await?
        .map(Receipt::Wake))
}

async fn start(
    tx: &mut Tx<'_>,
    sender: &Sender,
    route: &Route,
    address: Value,
    signal: Value,
    id: Uuid,
) -> Result<Option<Receipt>, sqlx::Error> {
    if route.target_requires_participant && !address["target_pool"].is_object() {
        return Ok(None);
    }
    let ids:Vec<i32>=sqlx::query_scalar(
        statements::START_SELECT_DEFINITIONS
    ).bind(sender.process_id).bind(sender.owner_user_id).bind(sender.agent_id)
        .bind(route.message_ref["namespace"].as_str().unwrap_or_default()).bind(&route.target_node)
        .fetch_all(&mut **tx).await?;
    let mut selected = None;
    for target in ids {
        let xml: String =
            sqlx::query_scalar(statements::START_SELECT_DEFINITIONS_2)
                .bind(target)
                .fetch_one(&mut **tx)
                .await?;
        if route.matches(&xml, address.get("target_pool")) && selected.replace(target).is_some() {
            return Ok(None);
        }
    }
    let Some(target) = selected else {
        return Ok(None);
    };
    match signal_starts::admit(
        tx,
        sender.launcher_agent_id,
        sender.requester_user_id,
        target,
        &route.target_node,
        &format!("bpmn-message:{id}"),
        signal,
        Some(address),
    )
    .await
    {
        Ok(run) => Ok(run.map(Receipt::Start)),
        Err(Error::Unavailable | Error::Unsupported) => Ok(None),
        Err(Error::Storage(e)) => Err(e),
    }
}
