//! An execution turn is only usable with the Services authority, LLM journal, and
//! File Share ports. There is deliberately no unauthenticated production runner.
use std::time::Duration;

use serde_json::Value;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use super::{
    contracts::{ArtifactSource, ExchangeError, Observation, Request, Snapshot, Status},
    download,
    provider::{Provider, Transport},
    store::{self, Delivery, Identity, Lease, Next, RunError, WorkerScope},
};

pub(crate) struct AuthorizedProvider {
    pub provider: Provider,
    pub transport: Transport,
    pub callback: String,
}

/// The implementation must revalidate the deferred permission and frozen
/// provider/model/account before returning any credentials, and journal physical
/// calls using the same execution identity. A timeout is not a denied effect.
pub(crate) trait Effects {
    async fn provider(
        &self,
        lease: &Lease,
        request: &Request,
    ) -> Result<AuthorizedProvider, RunError>;
    /// Reserve the physical call in the same transaction as the submission fence.
    async fn journal_submission(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        lease: &Lease,
        request: &Request,
    ) -> Result<(Uuid, AuthorizedProvider), RunError>;
    async fn journal_observation(
        &self,
        lease: &Lease,
        call: Uuid,
        observation: &Observation,
    ) -> Result<(), RunError>;
    async fn authorize_delivery_in(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        lease: &Lease,
    ) -> Result<(), RunError>;
    /// Return the canonical File Share URI. Never retry an uncertain create.
    async fn create_file(&self, lease: &Lease, delivery: &Delivery) -> Result<String, RunError>;
    /// Complete the deferred service permit atomically with the settled marker.
    async fn settle(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        lease: &Lease,
        outcome: &Snapshot,
    ) -> Result<(), RunError>;
}

#[cfg(test)]
pub(crate) async fn turn(pool: &PgPool, id: Uuid, effects: &impl Effects) -> Result<(), RunError> {
    let Some(lease) = store::claim(pool, id).await? else {
        return Ok(());
    };
    run_leased(pool, &lease, effects, false).await
}

/// One scheduler iteration, with the same effect fences as a direct turn.
pub(super) async fn turn_next(
    pool: &PgPool,
    effects: &impl Effects,
    scope: WorkerScope,
) -> Result<Option<Uuid>, RunError> {
    let Some(lease) = store::claim_next(pool, scope).await? else {
        return Ok(None);
    };
    run_leased(pool, &lease, effects, true).await?;
    Ok(Some(lease.id))
}

async fn run_leased(
    pool: &PgPool,
    lease: &Lease,
    effects: &impl Effects,
    scheduled: bool,
) -> Result<(), RunError> {
    let action = async {
        // A crash between the terminal transition and settlement leaves a
        // receipt to close. Ordinary active rows have nothing to settle yet.
        if Status::parse(&lease.status).is_some_and(|s| s.terminal() || s == Status::Unknown)
            && settle(pool, lease, effects, scheduled).await?
        {
            return Ok(true);
        }
        if lease.retired() {
            store::close_retired_operation(pool, lease).await?;
            return settle(pool, lease, effects, scheduled).await;
        }
        match advance(pool, lease, effects).await {
            Err(RunError::Unauthorized) if scheduled => {
                // Closing a revoked operation must not leave the original
                // physical call running forever. A known outcome is immutable.
                if let Some(call) = call_id(&lease.checkpoint) {
                    effects
                        .journal_observation(lease, call, &Observation::Unknown)
                        .await?;
                }
                store::close_denied_operation(pool, lease).await?;
            }
            result => result?,
        }
        settle(pool, lease, effects, scheduled).await
    };
    // The persistent lease controls recovery after worker loss, never the
    // duration of an inference, download or external publication.
    let maintain = async {
        loop {
            tokio::time::sleep(Duration::from_secs(store::LEASE_SECONDS as u64 / 3)).await;
            if let Err(error) = store::renew(pool, lease).await {
                return Err(error);
            }
        }
    };
    let outcome = tokio::select! {
        biased;
        result = action => result,
        error = maintain => error,
    };
    match outcome {
        Ok(true) => Ok(()),
        Ok(false) => store::release(pool, lease, scheduled, false).await,
        Err(error) => {
            match &error {
                RunError::Admission(cause) => tracing::debug!(code = cause.inference_error().code(), "Multimedia admission failed"),
                RunError::Journal(cause) => tracing::debug!(kind = ?std::mem::discriminant(cause), "Multimedia journal failed"),
                _ => {}
            }
            if store::release(pool, lease, scheduled, true).await.is_err() {
                tracing::error!(run_id=%lease.id, "Failed to release multimedia run lease");
            }
            Err(error)
        }
    }
}

async fn settle(
    pool: &PgPool,
    lease: &Lease,
    effects: &impl Effects,
    scheduled: bool,
) -> Result<bool, RunError> {
    let mut tx = pool.begin().await?;
    let Some(result) = store::settled_outcome(&mut tx, lease).await? else {
        tx.commit().await?;
        return Ok(false);
    };
    effects.settle(&mut tx, lease, &result).await?;
    store::mark_settled(&mut tx, lease, scheduled).await?;
    tx.commit().await?;
    Ok(true)
}

async fn advance(pool: &PgPool, lease: &Lease, effects: &impl Effects) -> Result<(), RunError> {
    let phase = lease.next()?;
    if let Next::Deliver(count) = phase {
        if lease.status == Status::Cancelling.name() {
            return Ok(());
        }
        for ordinal in 0..count as i32 {
            let mut authority = pool.begin().await?;
            store::lock(&mut authority, lease).await?;
            effects.authorize_delivery_in(&mut authority, lease).await?;
            let delivery = store::begin_delivery_in(&mut authority, lease, ordinal).await?;
            authority.commit().await?;
            let Some(delivery) = delivery else {
                continue;
            };
            #[cfg(target_os = "linux")]
            if lease.input["destination"] == "file://" {
                let Some(root) = crate::core::storage::configured_file_root() else {
                    return store::delivery_uncertain(pool, lease).await;
                };
                let mut tx = pool.begin().await?;
                store::lock(&mut tx, lease).await?;
                effects.authorize_delivery_in(&mut tx, lease).await?;
                let published = store::deliver_managed_in(&mut tx, lease, delivery, &root).await;
                match published {
                    Ok(()) => {
                        tx.commit().await?;
                        continue;
                    }
                    Err(RunError::LostLease) => return Err(RunError::LostLease),
                    Err(_) => {
                        tx.rollback().await?;
                        return store::delivery_uncertain(pool, lease).await;
                    }
                }
            }
            let uri = match effects.create_file(lease, &delivery).await {
                Ok(uri) => uri,
                _ => return store::delivery_uncertain(pool, lease).await,
            };
            store::confirm_delivery(pool, lease, &delivery, &uri).await?;
        }
        if !store::finish(pool, lease).await? {
            store::delivery_uncertain(pool, lease).await?;
        }
        return Ok(());
    }
    if phase == Next::Uncertain {
        if let Some(call) = call_id(&lease.checkpoint) {
            effects
                .journal_observation(lease, call, &Observation::Unknown)
                .await?;
        }
        return uncertain(pool, lease).await;
    }
    let input: Request = Request::from_checkpoint(lease.input["request"].clone())
        .map_err(|_| RunError::InvalidCheckpoint)?;
    if !input.valid() {
        return Err(RunError::InvalidCheckpoint);
    }
    if lease.status == Status::Cancelling.name() && phase == Next::Submit {
        return Ok(());
    }
    let (result, call) = match phase {
        Next::Submit => {
            let mut tx = pool.begin().await?;
            store::lock(&mut tx, lease).await?;
            let (call, authority) = effects.journal_submission(&mut tx, lease, &input).await?;
            store::begin_submission(&mut tx, lease, call).await?;
            tx.commit().await?;
            (
                authority
                    .provider
                    .submit(&authority.transport, &input, &authority.callback)
                    .await,
                Some(call),
            )
        }
        Next::Poll(id) => {
            let authority = effects.provider(lease, &input).await?;
            (
                authority
                    .provider
                    .poll(&authority.transport, &input, id)
                    .await,
                call_id(&lease.checkpoint),
            )
        }
        _ => return Err(RunError::InvalidCheckpoint),
    };
    let submitted = phase == Next::Submit;
    let result = match result {
        Ok(result) => result,
        Err(ExchangeError::InvalidRequest | ExchangeError::Rejected) if submitted => {
            Observation::Failed
        }
        Err(ExchangeError::Unavailable) if !submitted => {
            return store::provider_retry(pool, lease).await;
        }
        Err(ExchangeError::UncertainSubmission | ExchangeError::Unavailable) if submitted => {
            Observation::Unknown
        }
        Err(ExchangeError::InvalidOutput) if submitted => Observation::Unknown,
        Err(_) => return Err(RunError::InvalidOutput),
    };
    // Persist the provider's id and identity before downloading or journaling a result.

    match result {
        Observation::Complete {
            ref external_id,
            ref artifacts,
            cost,
        } => {
            let identity: Vec<_> = artifacts
                .iter()
                .map(|a| Identity {
                    external_id: &a.external_id,
                    media_type: a.media_type.name(),
                })
                .collect();
            store::announce_outputs(pool, lease, external_id.as_deref(), &identity, cost).await?;
            journal(effects, lease, call, &result).await?;
            let Observation::Complete { artifacts, .. } = result else {
                unreachable!()
            };
            let count = artifacts.len();
            let recorded = store::receipt_ordinals(pool, lease).await?;
            for (ordinal, artifact) in artifacts.into_iter().enumerate() {
                if recorded.contains(&(ordinal as i32)) {
                    continue;
                }
                let content = match artifact.source {
                    ArtifactSource::Content(bytes) => bytes,
                    ArtifactSource::PublicUrl(url) => {
                        let mut tx = pool.begin().await?;
                        store::lock(&mut tx, lease).await?;
                        effects.authorize_delivery_in(&mut tx, lease).await?;
                        tx.commit().await?;
                        match download::fetch(url).await {
                            Ok(bytes) => bytes,
                            Err(ExchangeError::Unavailable) => {
                                return store::provider_retry(pool, lease).await;
                            }
                            Err(_) => return Err(RunError::InvalidOutput),
                        }
                    }
                };
                store::save_receipt(
                    pool,
                    lease,
                    ordinal as i32,
                    &artifact.external_id,
                    artifact.media_type,
                    content,
                )
                .await?;
            }
            store::outputs_ready(pool, lease, count).await
        }
        Observation::Running { ref external_id } => {
            let status = if lease.status == Status::Cancelling.name() {
                Status::Cancelling
            } else {
                Status::Waiting
            };
            store::observe(pool, lease, Some(external_id), status, None, None).await
        }
        Observation::Unknown if submitted => {
            journal(effects, lease, call, &result).await?;
            uncertain(pool, lease).await
        }
        Observation::Unknown => Ok(()), // a known task id is safe to poll again
        Observation::Failed => {
            journal(effects, lease, call, &result).await?;
            store::observe(
                pool,
                lease,
                None,
                Status::Error,
                Some(("provider_rejected", "The provider rejected the generation.")),
                None,
            )
            .await
        }
    }
}

fn call_id(checkpoint: &Value) -> Option<Uuid> {
    checkpoint["call_id"]
        .as_str()
        .and_then(|id| id.parse().ok())
}

async fn uncertain(pool: &PgPool, lease: &Lease) -> Result<(), RunError> {
    store::observe(
        pool,
        lease,
        None,
        Status::Unknown,
        Some((
            "submission_unknown",
            "Provider admission could not be confirmed. No automatic resubmission.",
        )),
        None,
    )
    .await
}

async fn journal(
    effects: &impl Effects,
    lease: &Lease,
    call: Option<Uuid>,
    observation: &Observation,
) -> Result<(), RunError> {
    if let Some(call) = call {
        effects
            .journal_observation(lease, call, observation)
            .await?;
    }
    Ok(())
}
