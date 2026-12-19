//! Deliver already staged BPMN Message Flows. Claim, wake (or start), and
//! acknowledge in one transaction. Never guess a recipient after ambiguity.
use super::{run_events::Signal, scheduled_admission::Error, signal_deliveries, signal_starts};
use chrono::Utc;
use serde_json::{Value, json};
use sqlx::{Acquire, FromRow, PgPool, Postgres, Transaction};
use tokio::time::Duration;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

mod route;
use route::Route;
#[cfg(test)]
mod tests;
type Tx<'a> = Transaction<'a, Postgres>;

pub(crate) async fn serve(pool: PgPool, shutdown: CancellationToken) {
    let mut timer = crate::app::signals::DELIVERY.clock(Duration::from_secs(1));
    loop {
        tokio::select! {biased; _=shutdown.cancelled()=>return, _=timer.tick()=>{}}
        tokio::select! {biased; _=shutdown.cancelled()=>return,
            result=tokio::time::timeout(Duration::from_secs(60),tick(&pool))=>{
                timer.deadline(sqlx::query_scalar("SELECT min(available_at) FROM public.process_message_dispatches
                    WHERE delivered_at IS NULL").fetch_one(&pool).await);
                if !matches!(result,Ok(Ok(()))) {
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
        "SELECT id,route,correlation,payload,source_occurrence_id FROM public.process_message_dispatches
         WHERE delivered_at IS NULL AND available_at<=statement_timestamp() AND ($1::uuid IS NULL OR id=$1)
         ORDER BY available_at,id LIMIT 1 FOR UPDATE SKIP LOCKED"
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
            "UPDATE public.process_message_dispatches SET delivered_at=clock_timestamp(),
            target_occurrence_id=$2,target_run_id=$3 WHERE id=$1",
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
            "UPDATE public.process_message_dispatches SET attempts=least(attempts,6)+1,
            available_at=clock_timestamp()+least(120,1 << (least(attempts,6)+1))*interval '1 second'
            WHERE id=$1",
        )
        .bind(id)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(true)
}

async fn deliver(tx: &mut Tx<'_>, dispatch: Dispatch) -> Result<Option<Receipt>, sqlx::Error> {
    let Ok(route) = serde_json::from_value::<Route>(dispatch.route) else {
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
        "SELECT r.id,r.process_id,r.launcher_agent_id,r.requester_user_id,d.owner_user_id,d.agent_id
         FROM public.process_node_runs n JOIN public.process_runs r ON r.id=n.run_id
         JOIN public.process_definitions d ON d.id=r.process_id
         WHERE n.id=$1 AND r.engine_code='galaris' AND r.deleted_at IS NULL AND d.deleted_at IS NULL
           AND (d.owner_user_id IS NOT NULL OR d.agent_id IS NOT NULL) FOR SHARE OF d,r"
    ).bind(dispatch.source_occurrence_id).fetch_optional(&mut **tx).await? else {return Ok(None)};
    if route.instantiates {
        return start(tx, &sender, &route, signal, dispatch.id).await;
    }
    let mut expected = json!({"message_ref":route.message_ref,"correlation":signal["correlation"]});
    let nodes = if route.waiting_targets.is_empty() {
        expected["node_key"] = json!(route.target_node);
        std::slice::from_ref(&route.target_node)
    } else {
        &route.waiting_targets
    };
    let ids:Vec<Uuid>=sqlx::query_scalar(
        "SELECT r.id FROM public.process_runs r JOIN public.process_definitions d ON d.id=r.process_id
         WHERE r.id<>$1 AND r.engine_code='galaris' AND r.deleted_at IS NULL AND d.deleted_at IS NULL
           AND r.launcher_agent_id=$2 AND r.requester_user_id IS NOT DISTINCT FROM $3
           AND d.owner_user_id IS NOT DISTINCT FROM $4 AND d.agent_id IS NOT DISTINCT FROM $5
           AND r.status IN ('waiting','running') AND (EXISTS(
             SELECT FROM public.process_node_runs n WHERE n.run_id=r.id AND n.status='waiting'
               AND n.context->'pending_waits' @> $6 AND n.context->>'wake_receipt' IS NULL)
             OR ($7 AND r.engine_metadata#>'{native,scope_messages}' @> $8))
         ORDER BY r.id LIMIT 100 FOR SHARE OF d FOR UPDATE OF r"
    ).bind(sender.id).bind(sender.launcher_agent_id).bind(sender.requester_user_id)
        .bind(sender.owner_user_id).bind(sender.agent_id).bind(json!([expected]))
        .bind(!route.waiting_targets.is_empty()).bind(json!([{"wait":expected}]))
        .fetch_all(&mut **tx).await?;
    if ids.len() == 100 {
        return Ok(None);
    }
    let mut selected = None;
    let at = Utc::now();
    for run in ids {
        let row:Option<(String,Option<Value>)>=sqlx::query_as(
            "SELECT launch_snapshot#>>'{definition,xml}',launch_snapshot->'bpmn_participant'
             FROM public.process_runs WHERE id=$1 AND launch_snapshot#>>'{definition,xml}' IS NOT NULL
              AND status IN ('waiting','running') AND deleted_at IS NULL"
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
    signal: Value,
    id: Uuid,
) -> Result<Option<Receipt>, sqlx::Error> {
    if !signal["payload"].is_null() || route.target_requires_participant {
        return Ok(None);
    }
    let ids:Vec<i32>=sqlx::query_scalar(
        "SELECT id FROM public.process_definitions WHERE id<>$1 AND owner_user_id IS NOT DISTINCT FROM $2
          AND agent_id IS NOT DISTINCT FROM $3 AND deleted_at IS NULL AND NOT archived AND code IS NOT NULL
          AND strpos(bpmn_xml,$4)>0 AND strpos(bpmn_xml,$5)>0 ORDER BY id LIMIT 100 FOR SHARE"
    ).bind(sender.process_id).bind(sender.owner_user_id).bind(sender.agent_id)
        .bind(route.message_ref["namespace"].as_str().unwrap_or_default()).bind(&route.target_node)
        .fetch_all(&mut **tx).await?;
    if ids.len() == 100 {
        return Ok(None);
    }
    let mut selected = None;
    for target in ids {
        let xml: String =
            sqlx::query_scalar("SELECT bpmn_xml FROM public.process_definitions WHERE id=$1")
                .bind(target)
                .fetch_one(&mut **tx)
                .await?;
        if route.matches(&xml, None) && selected.replace(target).is_some() {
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
        None,
    )
    .await
    {
        Ok(run) => Ok(run.map(Receipt::Start)),
        Err(Error::Unavailable | Error::Unsupported) => Ok(None),
        Err(Error::Storage(e)) => Err(e),
    }
}
