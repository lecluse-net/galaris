//! Personal speech and embedding calls share text provider arbitration.
//! While waiting, only an opaque destination stamp and a ticket survive.
use super::super::worker::arbitration::Ticket;
use super::{
    AdmissionError, ConfiguredModel, InferenceError, budget, check_provider_capacity,
    signed_credential_revision,
};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};
use std::time::Duration;
use tokio::time::{Instant, sleep, sleep_until};
use tokio_util::sync::CancellationToken;

pub(in crate::app::llm) struct PendingDirect {
    ticket: Ticket,
    stamp: [u8; 32],
}

impl PendingDirect {
    /// Tokens and grants can be revoked while a provider stays full.
    /// Check only the caller's authority until the next admission turn.
    pub async fn wait_for_turn<E, F: Future<Output = Result<(), E>>>(
        &self,
        stop: &CancellationToken,
        deadline: Instant,
        recheck: impl Fn() -> F,
    ) -> Result<bool, E> {
        tokio::select! {
            biased;
            _ = stop.cancelled() => Ok(false),
            _ = sleep_until(deadline) => Ok(false),
            _ = self.ticket.wake() => Ok(true),
            error = async {
                loop {
                    sleep(Duration::from_secs(3)).await;
                    if let Err(error) = recheck().await {
                        break error;
                    }
                }
            } => Err(error),
        }
    }

    pub(super) async fn admit(
        pending: &mut Option<Self>,
        tx: &mut Transaction<'_, Postgres>,
        requester: i32,
        model: &ConfiguredModel,
        binding: Value,
        priority: i32,
        limit: i32,
    ) -> Result<(Ticket, DateTime<Utc>), AdmissionError> {
        // Live capacity, prices and budget may change. Never reroute private
        // documents or audio to a different account while queued.
        let stamp: [u8; 32] = Sha256::digest(
            json!([
                model.llm_id,
                model.model_name,
                model.provider_id,
                model.catalog_code,
                model.provider_type,
                model.base_url,
                model.owner_id,
                binding,
                signed_credential_revision(model.api_key.as_deref())
            ])
            .to_string(),
        )
        .into();
        let queued = pending.get_or_insert_with(|| Self {
            stamp,
            ticket: Ticket::personal(
                requester,
                priority as u8,
                model.provider_id,
                model.catalog_code.as_deref(),
            ),
        });
        if stamp != queued.stamp {
            return Err(AdmissionError::Inference(InferenceError::ModelNotFound));
        }
        if !queued.ticket.try_turn() {
            return Err(AdmissionError::ProviderCapacity);
        }
        let shared = model.catalog_code.as_deref() == Some("openai-chatgpt");
        if let Err(error) = check_provider_capacity(tx, model.provider_id, priority, limit, shared).await {
            if matches!(error, AdmissionError::ProviderCapacity) {
                queued.ticket.defer(true);
            }
            return Err(error);
        }
        let started_at = match budget::admit(tx, Some(requester), None).await {
            Ok(started) => started,
            Err(error) => {
                queued.ticket.defer(false);
                return Err(error);
            }
        };
        let queued = pending
            .take()
            .ok_or(AdmissionError::Inference(InferenceError::ModelNotFound))?;
        Ok((queued.ticket, started_at))
    }
}
