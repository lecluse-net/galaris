//! Deliver already-addressed BPMN broadcasts; never create a new subscription.
//! Interrupting scope subscriptions remain with the engine that owns their tokens.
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
#[cfg(test)]
mod tests;

type Tx<'a> = Transaction<'a, Postgres>;
type Result<T> = std::result::Result<T, sqlx::Error>;

pub(crate) async fn serve(pool: PgPool, shutdown: CancellationToken) {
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
            result=tokio::time::timeout(Duration::from_secs(60),batch(&pool))=>{
                if !matches!(result,Ok(Ok(()))){timer.retry(); tracing::warn!("Process signal delivery failed");}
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
        "SELECT d.* FROM public.process_signal_deliveries d
          WHERE d.settled_at IS NULL AND d.target_scope_key IS NULL
            AND ($1::uuid IS NULL OR d.target_occurrence_id=$1)
            AND NOT EXISTS (SELECT FROM public.process_signal_deliveries older
                WHERE older.target_occurrence_id=d.target_occurrence_id AND older.settled_at IS NULL
                  AND (older.emitted_at,older.emission_index,older.id)<(d.emitted_at,d.emission_index,d.id))
          ORDER BY d.emitted_at,d.emission_index,d.id LIMIT 1 FOR UPDATE OF d SKIP LOCKED")
      .bind(target).fetch_optional(&mut **tx).await?;
    let Some(delivery) = delivery else {
        return Ok(None);
    };
    // A previous emission may have committed while this worker was waiting
    // for the target run. Re-read the head in a fresh statement snapshot.
    sqlx::query(
        "SELECT FROM public.process_runs r JOIN public.process_node_runs n ON n.run_id=r.id
        WHERE n.id=$1 FOR UPDATE OF r",
    )
    .bind(delivery.target_occurrence_id)
    .execute(&mut **tx)
    .await?;
    let first: Uuid = sqlx::query_scalar(
        "SELECT id FROM public.process_signal_deliveries
        WHERE target_occurrence_id=$1 AND settled_at IS NULL
        ORDER BY emitted_at,emission_index,id LIMIT 1",
    )
    .bind(delivery.target_occurrence_id)
    .fetch_one(&mut **tx)
    .await?;
    if first != delivery.id {
        return Ok(None);
    }
    let accepted = delivery.apply(tx).await?;
    sqlx::query(
        "UPDATE public.process_signal_deliveries SET accepted=$2,settled_at=clock_timestamp()
        WHERE id=$1 AND settled_at IS NULL",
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
            || !(1..=2048).contains(&reference["namespace"].as_str()?.chars().count())
        {
            return None;
        }
        let mut event = json!({"event_id":self.id,"signal_ref":reference});
        if let Some(payload) = self.payload.as_ref().filter(|v| !v.is_null()) {
            let mut spaces = 0;
            let mut remaining = 20_000;
            if !call_profile::envelope(payload, 0, &mut remaining, &mut spaces)
                || payload.to_string().len() + spaces > 2_000_000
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
            "SELECT target.id,source.process_id,target.process_id
             FROM public.process_node_runs receiver
             JOIN public.process_runs target ON target.id=receiver.run_id
             JOIN public.process_node_runs emitter ON emitter.id=$1
             JOIN public.process_runs source ON source.id=emitter.run_id
             WHERE receiver.id=$2 AND source.engine_code='galaris' AND target.engine_code='galaris'
               AND source.launcher_agent_id=target.launcher_agent_id
               AND source.requester_user_id IS NOT DISTINCT FROM target.requester_user_id
               AND source.deleted_at IS NULL AND target.deleted_at IS NULL",
        )
        .bind(self.source_occurrence_id)
        .bind(self.target_occurrence_id)
        .fetch_optional(&mut **tx)
        .await?;
        let Some((run, source, target)) = pair else {
            return Ok(false);
        };
        let owners: Vec<(Option<i32>, Option<i32>)> = sqlx::query_as(
            "SELECT owner_user_id,agent_id FROM public.process_definitions
             WHERE id IN ($1,$2) AND deleted_at IS NULL ORDER BY id FOR SHARE",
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
