//! Deliver already-addressed BPMN broadcasts; never create a new subscription.
//! Interrupting scope subscriptions remain with the engine that owns their tokens.
use crate::app::process::persistence::signal_deliveries as statements;
use super::{
    bpmn_linear_compiler::call_profile,
    run_events::{self, waits},
};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::{FromRow, PgPool, Postgres, Transaction};
use std::time::Duration;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

mod acceptance;
pub(super) mod profile;
pub(super) use acceptance::{accept_signal, matching_signal_waits};
#[cfg(all(test, galaris_server))]
#[path = "tests/signal_deliveries/mod.rs"]
mod tests;

type Tx<'a> = Transaction<'a, Postgres>;
type Result<T> = std::result::Result<T, sqlx::Error>;

pub async fn serve(pool: PgPool, shutdown: CancellationToken) {
    let mut timer = crate::app::signals::DELIVERY.clock(Duration::from_secs(1));
    loop {
        tokio::select! {
            biased;
            _=shutdown.cancelled()=>return,
            _=timer.tick()=>{}
        }
        tokio::select! {
            biased;
            _=shutdown.cancelled()=>return,
            result=batch(&pool)=>{
                if result.is_err(){timer.retry(); tracing::warn!("Process signal delivery failed");}
            }
        }
    }
}

async fn batch(pool: &PgPool) -> Result<()> {
    for _ in 0..16 {
        let mut tx = pool.begin().await?;
        let settled = deliver(&mut tx, None).await?;
        tx.commit().await?;
        if settled.is_none() {
            return Ok(());
        }
    }
    crate::app::signals::DELIVERY.wake();
    Ok(())
}

#[derive(FromRow)]
struct Delivery {
    id: Uuid,
    source_occurrence_id: Uuid,
    target_occurrence_id: Uuid,
    target_node_key: String,
    emitted_at: DateTime<Utc>,
    reference: Value,
    payload: Option<Value>,
}

async fn deliver(tx: &mut Tx<'_>, target: Option<Uuid>) -> Result<Option<bool>> {
    // Do not skip over an earlier emission for the same occurrence even if
    // another worker owns its lock, or if a scoped handler must run first.
    let delivery=sqlx::query_as::<_,Delivery>(
        statements::DELIVER_SELECT_SIGNAL_DELIVERIES)
      .bind(target).fetch_optional(&mut **tx).await?;
    let Some(delivery) = delivery else {
        return Ok(None);
    };
    // A previous emission may have committed while this worker was waiting
    // for the target run. Re-read the head in a fresh statement snapshot.
    sqlx::query(
        statements::DELIVER_SELECT_RUNS,
    )
    .bind(delivery.target_occurrence_id)
    .execute(&mut **tx)
    .await?;
    let first: Uuid = sqlx::query_scalar(
        statements::DELIVER_SELECT_SIGNAL_DELIVERIES_2,
    )
    .bind(delivery.target_occurrence_id)
    .fetch_one(&mut **tx)
    .await?;
    if first != delivery.id {
        return Ok(None);
    }
    let accepted = delivery.apply(tx).await?;
    sqlx::query(
        statements::DELIVER_UPDATE_SIGNAL_DELIVERIES,
    )
    .bind(delivery.id)
    .bind(accepted)
    .execute(&mut **tx)
    .await?;
    Ok(Some(accepted))
}

impl Delivery {
    fn event(&self) -> Option<Value> {
        let reference = &self.reference;
        if reference.as_object()?.len() != 2
            || !run_events::identifier(reference["id"].as_str()?, true)
            || reference["namespace"].as_str()?.is_empty()
        {
            return None;
        }
        let mut event = json!({"event_id":self.id,"signal_ref":reference});
        if let Some(payload) = self.payload.as_ref().filter(|v| !v.is_null()) {
            if !call_profile::envelope(payload)
            {
                return None;
            }
            event["payload"] = payload.clone();
        }
        Some(event)
    }

    async fn apply(&self, tx: &mut Tx<'_>) -> Result<bool> {
        let Some(event) = self.event() else {
            return Ok(false);
        };
        // The sender may already have completed. Compare the requester and
        // launcher of the original runs, then lock both current owners in ID order.
        let pair: Option<(Uuid, i32, i32)> = sqlx::query_as(
            statements::APPLY_SELECT_NODE_RUNS,
        )
        .bind(self.source_occurrence_id)
        .bind(self.target_occurrence_id)
        .fetch_optional(&mut **tx)
        .await?;
        let Some((run, source, target)) = pair else {
            return Ok(false);
        };
        let owners: Vec<(Option<i32>, Option<i32>)> = sqlx::query_as(
            statements::APPLY_SELECT_DEFINITIONS,
        )
        .bind(source)
        .bind(target)
        .fetch_all(&mut **tx)
        .await?;
        let expected = if source == target { 1 } else { 2 };
        if owners.len() != expected || owners[0] == (None, None) || owners.first() != owners.last()
        {
            return Ok(false);
        }
        Ok(acceptance::accept(
            tx,
            run,
            &event,
            std::slice::from_ref(&self.target_node_key),
            Some(self.target_occurrence_id),
            self.emitted_at,
        )
        .await?
        .is_some())
    }
}
