//! Paid image transport, fenced by one committed LLM ledger permit per request.

#[cfg(target_os = "linux")]
pub(crate) mod delegated;
#[cfg(test)]
pub(crate) mod fixture;
use std::time::Duration;

use serde_json::json;
use sqlx::{PgPool, Postgres, Transaction};
use tokio::time::{Instant, interval_at};
use tokio_util::sync::CancellationToken;

use crate::{
    app::{
        harness::contracts::InferenceError,
        llm::{
            model_admission::{
                AdmissionError,
                specialist::avatar::{AvatarModel, select_default_in, select_delegated_in},
            },
            store::specialist::{
                SpecialistError,
                avatar::{Call, Outcome, begin_in},
            },
        },
    },
    core::params::crypto::Encryption,
};

use super::{dimensions::Pixels, native};

const PORTRAIT_SIZE: u32 = 1024;
const RENEW_INTERVAL: Duration = Duration::from_secs(30);

#[derive(Debug)]
pub(crate) enum Error {
    Unavailable,
    Forbidden,
    Capacity,
    Budget,
    Changed,
    Storage,
    ProviderRejected { model: String, status: u16 },
    ProviderFailed,
}

impl From<AdmissionError> for Error {
    fn from(error: AdmissionError) -> Self {
        match error {
            AdmissionError::Inference(
                InferenceError::Forbidden | InferenceError::SubscriptionDenied,
            ) => Self::Forbidden,
            AdmissionError::Inference(InferenceError::Storage) => Self::Storage,
            AdmissionError::ProviderCapacity | AdmissionError::BudgetBusy => Self::Capacity,
            AdmissionError::BudgetExhausted => Self::Budget,
            _ => Self::Unavailable,
        }
    }
}

impl From<SpecialistError> for Error {
    fn from(error: SpecialistError) -> Self {
        match error {
            SpecialistError::Admission(error) => error.into(),
            SpecialistError::Journal(_) => Self::Storage,
        }
    }
}

async fn selection(
    tx: &mut Transaction<'_, Postgres>,
    encryption: Option<&Encryption>,
    source: Source,
) -> Result<(AvatarModel, native::Driver), Error> {
    let model = match source {
        Source::Browser(requester) => select_default_in(tx, encryption, requester).await?,
        Source::Agent(agent) => {
            select_delegated_in(tx, encryption.ok_or(Error::Unavailable)?, agent).await?
        }
    };
    let driver =
        native::Driver::for_provider(&model.binding().provider_code).ok_or(Error::Unavailable)?;
    Ok((model, driver))
}

/// Local model and account readiness only. Never starts an inference.
pub(crate) async fn portrait_available_in(
    tx: &mut Transaction<'_, Postgres>,
    encryption: Option<&Encryption>,
    requester: i32,
) -> Result<bool, Error> {
    match selection(tx, encryption, Source::Browser(requester)).await {
        Ok(_) => Ok(true),
        Err(Error::Unavailable | Error::Forbidden) => Ok(false),
        Err(error) => Err(error),
    }
}

#[derive(Clone, Copy)]
enum Source {
    Browser(i32),
    Agent(i32),
}

pub(crate) use crate::app::llm::store::specialist::avatar::WorkSource;
struct Job {
    preferred: Option<Pixels>,
    work: Option<WorkSource>,
    source: Source,
    target: i32,
    prompt: String,
}

pub(crate) struct Prepared {
    job: Job,
    model: AvatarModel,
    attempt: native::Attempt,
    call: Call,
}

pub(crate) struct Retry {
    job: Job,
    model: AvatarModel,
    attempt: native::Attempt,
}

pub(crate) enum Dispatch {
    Generated(Vec<u8>),
    Retry(Retry),
}

/// The caller locks their real authorization and target snapshot before admission.
/// Only dispatch the returned attempt after this transaction commits.
pub(crate) async fn prepare_portrait_in(
    tx: &mut Transaction<'_, Postgres>,
    encryption: Option<&Encryption>,
    requester: i32,
    target: i32,
    prompt: String,
) -> Result<Prepared, Error> {
    prepare_in(
        tx,
        encryption,
        Job {
            source: Source::Browser(requester),
            work: None,
            target,
            prompt,
            preferred: Some(Pixels::new(PORTRAIT_SIZE, PORTRAIT_SIZE)),
        },
        Vec::new(),
    )
    .await
}

pub(crate) async fn delegated_binding(
    tx: &mut Transaction<'_, Postgres>,
    key: &Encryption,
    agent: i32,
) -> Result<serde_json::Value, Error> {
    let (model, _) = selection(tx, Some(key), Source::Agent(agent)).await?;
    Ok(json!(model.approval_tag(key)))
}

pub(crate) async fn prepare_delegated_in(
    tx: &mut Transaction<'_, Postgres>,
    key: &Encryption,
    agent: i32,
    prompt: String,
    work: Option<WorkSource>,
) -> Result<Prepared, Error> {
    prepare_in(
        tx,
        Some(key),
        Job {
            source: Source::Agent(agent),
            work,
            target: agent,
            prompt,
            preferred: Some(Pixels::new(PORTRAIT_SIZE, PORTRAIT_SIZE)),
        },
        Vec::new(),
    )
    .await
}

async fn prepare_in(
    tx: &mut Transaction<'_, Postgres>,
    encryption: Option<&Encryption>,
    job: Job,
    sources: Vec<native::Source>,
) -> Result<Prepared, Error> {
    let (model, driver) = selection(tx, encryption, job.source).await?;
    let attempt = driver
        .prepare(
            &model.binding().provider_base_url,
            model.credential().to_owned(),
            native::Input {
                model: model.binding().model.clone(),
                prompt: job.prompt.clone(),
                preferred: job.preferred,
                sources,
            },
        )
        .map_err(|_| Error::Unavailable)?;
    reserve(tx, job, model, attempt, false).await
}

async fn reserve(
    tx: &mut Transaction<'_, Postgres>,
    job: Job,
    model: AvatarModel,
    attempt: native::Attempt,
    retry: bool,
) -> Result<Prepared, Error> {
    let trace = json!({
        "prompt":job.prompt,
        "history":[{"role":"user","content":job.prompt}],
        "preferred_size":job.preferred.map(|v|json!({"width":v.width,"height":v.height})),
        "selected_size":attempt.selected.as_ref().map(|size| json!({"width":size.pixels.width,"height":size.pixels.height})),
        "retry_same_model_without_resolution":retry,
    });
    let call = begin_in(tx, &model, job.target, &trace, job.work).await?;
    Ok(Prepared {
        job,
        model,
        attempt,
        call,
    })
}

impl Retry {
    /// Resolution fallback is another physical call with a new permit. A
    /// changed model, endpoint, credential or browser authorization cannot
    /// send the retained attempt.
    pub(crate) async fn admit_in(
        self,
        tx: &mut Transaction<'_, Postgres>,
        encryption: Option<&Encryption>,
    ) -> Result<Prepared, Error> {
        let (current, _) = selection(tx, encryption, self.job.source).await?;
        if !self.model.matches(&current) {
            return Err(Error::Changed);
        }
        reserve(tx, self.job, current, self.attempt, true).await
    }
}

impl Prepared {
    /// Once the browser submits an admitted request, dropping the HTTP handler
    /// must not leave the physical journal open. The detached job owns only
    /// provider execution/settlement. It cannot update the Agent portrait.
    pub(crate) async fn dispatch(
        self,
        pool: PgPool,
        shutdown: CancellationToken,
    ) -> Result<Dispatch, Error> {
        tokio::spawn(self.send(pool, shutdown))
            .await
            .map_err(|_| Error::Storage)?
    }

    async fn send(self, pool: PgPool, shutdown: CancellationToken) -> Result<Dispatch, Error> {
        let Self {
            job,
            model,
            attempt,
            call,
        } = self;
        call.renew(&pool).await.map_err(|_| Error::Storage)?;
        let provider = attempt.send();
        tokio::pin!(provider);
        let mut heartbeat = interval_at(Instant::now() + RENEW_INTERVAL, RENEW_INTERVAL);
        let response = loop {
            tokio::select! {
                biased;
                _ = shutdown.cancelled() => break None,
                reply = &mut provider => break Some(reply),
                _ = heartbeat.tick() => {
                    call.renew(&pool).await.map_err(|_| Error::Storage)?;
                }
            }
        };
        let (outcome, result) = match response {
            None => (Outcome::Cancelled, Err(Error::ProviderFailed)),
            Some(Ok(native::Outcome::Generated(output))) => {
                let dimensions = (output.image.pixels.width, output.image.pixels.height);
                let outcome = Outcome::Completed {
                    usage: &output.usage,
                    upstream_request_id: output.upstream_request_id.as_deref(),
                    dimensions,
                };
                // The durable usage record owns the physical success, even if
                // the later publication is rejected or the browser disconnects.
                call.settle(&pool, outcome)
                    .await
                    .map_err(|_| Error::Storage)?;
                return Ok(Dispatch::Generated(output.image.into_bytes()));
            }
            Some(Ok(native::Outcome::RetryWithoutResolution(attempt))) => (
                Outcome::ResolutionRejected,
                Ok(Dispatch::Retry(Retry {
                    job,
                    model,
                    attempt,
                })),
            ),
            Some(Err(native::Error::Rejected(status))) => (
                Outcome::Rejected,
                Err(Error::ProviderRejected {
                    model: model.binding().model.clone(),
                    status,
                }),
            ),
            Some(Err(native::Error::InvalidOutput)) => {
                (Outcome::InvalidOutput, Err(Error::ProviderFailed))
            }
            Some(Err(_)) => (Outcome::Unknown, Err(Error::ProviderFailed)),
        };
        call.settle(&pool, outcome)
            .await
            .map_err(|_| Error::Storage)?;
        result
    }
}
