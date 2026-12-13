//! Compose the normal LLM admission and billing with domain-owned authority and files.
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::{
    app::llm::{
        model_admission::specialist::{self, Binding, Specialty},
        store::{
            InferenceAuthority,
            specialist::{MediaLineage, MediaOutcome, reserve_media_in, settle_media_in},
        },
    },
    core::params::crypto::Encryption,
};

use super::{
    contracts::{Frame, Observation, Operation, Request, Snapshot},
    coordinator::{AuthorizedProvider, Effects},
    provider::{Provider, Transport},
    store::{self, Delivery, Lease, RunError},
};

#[derive(Clone, Copy)]
pub(crate) enum Effect {
    Submit,
    Poll,
    Deliver,
}

/// This port belongs to the runtime that owns the originating service permit
/// and File Share capability. No unscoped implementation is used by the server.
pub(crate) trait Runtime {
    async fn authorize_in(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        lease: &Lease,
        effect: Effect,
    ) -> Result<InferenceAuthority, RunError>;
    async fn settle_in(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        lease: &Lease,
        outcome: &Snapshot,
    ) -> Result<(), RunError>;
    async fn load_frozen_frames(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        lease: &Lease,
    ) -> Result<Vec<Frame>, RunError>;
    async fn create_file(&self, lease: &Lease, delivery: &Delivery) -> Result<String, RunError>;
}

pub(crate) struct NativeEffects<'a, R> {
    pub pool: &'a PgPool,
    pub encryption: Option<&'a Encryption>,
    pub callback_base: &'a str,
    pub runtime: &'a R,
}

pub(super) fn specialty(op: Operation) -> Result<Specialty, RunError> {
    match op {
        Operation::SoundGenerate => Ok(Specialty::SoundGenerate),
        Operation::MusicGenerate => Ok(Specialty::MusicGenerate),
        Operation::VideoGenerate => Ok(Specialty::VideoGenerate),
        _ => Err(RunError::InvalidCheckpoint),
    }
}

fn lineage(lease: &Lease, input: &Request) -> Result<MediaLineage, RunError> {
    Ok(MediaLineage {
        generation: lease.id,
        agent: lease.agent_id,
        work: lease.work_id,
        specialty: specialty(input.operation)?,
    })
}

fn frozen(lease: &Lease, input: &Request) -> Result<Binding, RunError> {
    let id = |name| {
        lease.input[name]
            .as_i64()
            .and_then(|id| i32::try_from(id).ok())
            .filter(|id| *id > 0)
            .ok_or(RunError::InvalidCheckpoint)
    };
    let text = |name| {
        lease.input[name]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .ok_or(RunError::InvalidCheckpoint)
    };
    Ok(Binding {
        llm_id: id("llm_id")?,
        provider_id: id("provider_id")?,
        provider_code: text("provider_code")?,
        provider_base_url: text("provider_base_url")?,
        model: input.model.clone(),
    })
}

impl<R: Runtime> NativeEffects<'_, R> {
    async fn selected(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        lease: &Lease,
        input: &Request,
        scope: &InferenceAuthority,
    ) -> Result<specialist::Model, RunError> {
        specialist::select_in(
            tx,
            self.encryption,
            lease.agent_id,
            scope.requester_user_id,
            specialty(input.operation)?,
            Some(&frozen(lease, input)?),
        )
        .await
        .map_err(RunError::Admission)
    }

    fn transport(
        &self,
        model: specialist::Model,
        lease: &Lease,
        frames: Vec<Frame>,
    ) -> Result<AuthorizedProvider, RunError> {
        let provider =
            Provider::from_code(&model.binding.provider_code).ok_or(RunError::InvalidCheckpoint)?;
        let transport = Transport::new(&model.binding.provider_base_url, model.credential)
            .map_err(|_| RunError::InvalidCheckpoint)?;
        let callback = format!(
            "{}/api/multimedia/callback/{}/{}",
            self.callback_base.trim_end_matches('/'),
            lease.id,
            lease.callback_token
        );
        Ok(AuthorizedProvider {
            provider,
            transport,
            callback,
            frames,
        })
    }
}

impl<R: Runtime> Effects for NativeEffects<'_, R> {
    async fn provider(
        &self,
        lease: &Lease,
        input: &Request,
    ) -> Result<AuthorizedProvider, RunError> {
        let mut tx = self.pool.begin().await?;
        store::lock(&mut tx, lease).await?;
        let scope = self
            .runtime
            .authorize_in(&mut tx, lease, Effect::Poll)
            .await?;
        let model = self.selected(&mut tx, lease, input, &scope).await?;
        let transport = self.transport(model, lease, Vec::new())?;
        tx.commit().await?;
        Ok(transport)
    }

    async fn journal_submission(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        lease: &Lease,
        input: &Request,
    ) -> Result<(Uuid, AuthorizedProvider), RunError> {
        let scope = self.runtime.authorize_in(tx, lease, Effect::Submit).await?;
        let model = self.selected(tx, lease, input, &scope).await?;
        if lease.input.get("pricing").is_some()
            && lease.input["pricing"]
                != super::admission::pricing_in(tx, model.binding.llm_id).await?
        {
            return Err(RunError::Unauthorized);
        }
        let frames = if lease.input["frames"]
            .as_array()
            .is_some_and(|frames| !frames.is_empty())
        {
            self.runtime.load_frozen_frames(tx, lease).await?
        } else {
            Vec::new()
        };
        let call = reserve_media_in(tx, &scope, &lineage(lease, input)?, &model)
            .await
            .map_err(|error| match error {
                crate::app::llm::store::specialist::SpecialistError::Admission(error) => {
                    RunError::Admission(error)
                }
                crate::app::llm::store::specialist::SpecialistError::Journal(error) => {
                    RunError::Journal(error)
                }
            })?;
        Ok((call, self.transport(model, lease, frames)?))
    }

    async fn journal_observation(
        &self,
        lease: &Lease,
        call: Uuid,
        observation: &Observation,
    ) -> Result<(), RunError> {
        let outcome = match observation {
            Observation::Running { .. } => return Ok(()),
            Observation::Complete { cost, .. } => MediaOutcome::Completed(*cost),
            Observation::Cancelled { cost } => MediaOutcome::Cancelled(*cost),
            Observation::Failed => MediaOutcome::Rejected,
            Observation::Unknown => MediaOutcome::Unknown,
        };
        let request: Request = serde_json::from_value(lease.input["request"].clone())
            .map_err(|_| RunError::InvalidCheckpoint)?;
        let mut tx = self.pool.begin().await?;
        store::lock(&mut tx, lease).await?;
        settle_media_in(&mut tx, &lineage(lease, &request)?, call, outcome)
            .await
            .map_err(RunError::Journal)?;
        tx.commit().await?;
        Ok(())
    }

    async fn authorize_delivery_in(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        lease: &Lease,
    ) -> Result<(), RunError> {
        self.runtime
            .authorize_in(tx, lease, Effect::Deliver)
            .await?;
        Ok(())
    }

    async fn create_file(&self, lease: &Lease, delivery: &Delivery) -> Result<String, RunError> {
        self.runtime.create_file(lease, delivery).await
    }

    async fn settle(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        lease: &Lease,
        outcome: &Snapshot,
    ) -> Result<(), RunError> {
        self.runtime.settle_in(tx, lease, outcome).await
    }
}
