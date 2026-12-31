//! Specialist calls have a physical permit and a domain-owned result. A file,
//! an audio stream or a provider job is never queued as a text inference.
use crate::{
    app::{
        inference::contracts::{AIResult, InferenceError},
        inference::{
            model_admission::specialist::{Model, Specialty, avatar::AvatarModel},
            store::{
                CallAccounting, InferenceAuthority, StoreError,
                specialist::{self, MediaLineage, avatar},
            },
        },
        voice::realtime::{Error, Settings},
    },
    bridge::openai::realtime::Session,
};
use serde_json::json;
use sqlx::{PgPool, Postgres, Transaction};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub(crate) use crate::app::inference::store::cancel_voice_calls_in;
pub(crate) use specialist::{
    MediaOutcome, SpecialistError, avatar::WorkSource, retire_video_calls_in,
};

type Tx<'a> = Transaction<'a, Postgres>;

#[cfg(test)]
#[path = "tests/media/mod.rs"]
mod tests;

/// One detached task owns both the commit and the only send. Dropping the
/// HTTP or tool future must not abandon an already charged physical call.
pub(crate) async fn after_commit<T, F>(
    tx: Tx<'static>,
    send: impl FnOnce() -> F + Send + 'static,
) -> Result<T, StoreError>
where
    T: Send + 'static,
    F: Future<Output = Result<T, StoreError>> + Send + 'static,
{
    tokio::spawn(async move {
        tx.commit().await?;
        send().await
    })
    .await
    .map_err(|_| StoreError::storage())?
}

/// Read-only media, including a segment or summary of a private recording.
/// The permit owns the lineage so the caller cannot switch agents or Work
/// attempts at settlement. The provider receives only the materialized input.
pub(crate) struct Analysis {
    call: Uuid,
    agent: i32,
    specialty: Specialty,
    work: Option<WorkSource>,
}

impl Analysis {
    pub(crate) async fn admit(
        tx: &mut Tx<'_>,
        owner: i32,
        agent: i32,
        specialty: Specialty,
        model: &Model,
        proof: &str,
        work: Option<WorkSource>,
    ) -> Result<Self, InferenceError> {
        if specialty != model.specialty()
            || !proof.bytes().all(|c| c.is_ascii_hexdigit())
            || work
                .is_some_and(|s| s.work_id.is_nil() || s.attempt_id.is_nil() || s.run_id.is_nil())
        {
            return Err(InferenceError::Forbidden);
        }
        let call = specialist::reserve_analysis(
            tx,
            owner,
            agent,
            specialty,
            model,
            specialist::AnalysisSource::File(proof, work),
        )
        .await
        .map_err(|error| match error {
            SpecialistError::Admission(error)
            | SpecialistError::Journal(StoreError::Admission(error)) => error.inference_error(),
            SpecialistError::Journal(StoreError::Database(_)) => InferenceError::Storage,
            SpecialistError::Journal(_) => InferenceError::Forbidden,
        })?;
        Ok(Self {
            call,
            agent,
            specialty,
            work,
        })
    }

    /// Dream holds the exact manual receipt and the current resource grant
    /// through admission. Its private source is never placed in the journal.
    pub(crate) async fn admit_dream(
        tx: &mut Tx<'_>,
        owner: i32,
        agent: i32,
        model: &Model,
        receipt: Uuid,
    ) -> Result<Self, InferenceError> {
        let specialty = model.specialty();
        if !matches!(
            specialty,
            Specialty::Transcription
                | Specialty::ImageRead
                | Specialty::DreamSummary
                | Specialty::DreamDocument
        ) {
            return Err(InferenceError::Forbidden);
        }
        let call = specialist::reserve_analysis(
            tx,
            owner,
            agent,
            specialty,
            model,
            specialist::AnalysisSource::Dream(receipt),
        )
        .await
        .map_err(|error| match error {
            SpecialistError::Admission(error) => error.inference_error(),
            SpecialistError::Journal(_) => InferenceError::Storage,
        })?;
        Ok(Self {
            call,
            agent,
            specialty,
            work: None,
        })
    }

    pub(crate) async fn dispatch<T, F>(
        self,
        tx: Tx<'static>,
        pool: PgPool,
        shutdown: CancellationToken,
        send: impl FnOnce() -> F + Send + 'static,
    ) -> Result<(T, Option<f64>), InferenceError>
    where
        T: Send + 'static,
        F: Future<Output = Result<(T, Option<f64>), InferenceError>> + Send + 'static,
    {
        after_commit(tx, move || async move {
            let result = tokio::select! {
                biased;
                _ = shutdown.cancelled() => Err(InferenceError::Cancelled),
                reply = send() => reply,
            };
            let outcome = match &result {
                Ok((_, cost)) => MediaOutcome::Completed(*cost),
                Err(InferenceError::Cancelled) => MediaOutcome::Cancelled(None),
                Err(_) => MediaOutcome::Unknown,
            };
            let mut tx = pool.begin().await?;
            specialist::settle_analysis(
                &mut tx,
                self.call,
                self.agent,
                self.specialty,
                outcome,
                self.work,
            )
            .await?;
            tx.commit().await?;
            Ok(result)
        })
        .await
        .map_err(|_| InferenceError::Storage)?
    }

    pub(crate) fn id(&self) -> Uuid {
        self.call
    }

    /// Transcript summarization records usage only. Neither source text nor
    /// generated prose is part of the call inspector for this private task.
    pub(crate) async fn settle_summary(
        self,
        tx: &mut Tx<'_>,
        result: &AIResult,
        accounting: CallAccounting,
        cancelled: bool,
    ) -> Result<(), StoreError> {
        if self.work.is_some()
            || !matches!(
                self.specialty,
                Specialty::AudioSegment | Specialty::AudioFinal
            )
        {
            return Err(StoreError::Conflict("Unexpected summary permit"));
        }
        let mut evidence = AIResult::from_prompts(String::new(), String::new());
        evidence.success = result.success;
        evidence.usage = result.usage;
        evidence.cost = result.cost;
        specialist::settle_transcript(
            tx,
            self.call,
            self.agent,
            self.specialty,
            &evidence,
            accounting,
            cancelled,
        )
        .await
    }
}

/// A durable job can be observed after a restart. It has exactly one model
/// permit whether the completion arrives by polling or by callback.
pub(crate) struct Generation(MediaLineage);

impl Generation {
    pub(crate) fn new(
        generation: Uuid,
        agent: i32,
        work: Option<Uuid>,
        specialty: Specialty,
    ) -> Option<Self> {
        if generation.is_nil()
            || work.is_some_and(|id| id.is_nil())
            || !matches!(
                specialty,
                Specialty::MusicGenerate | Specialty::SoundGenerate
            )
        {
            return None;
        }
        Some(Self(MediaLineage {
            generation,
            agent,
            work,
            specialty,
        }))
    }

    pub(crate) async fn admit(
        self,
        tx: &mut Tx<'_>,
        scope: &InferenceAuthority,
        model: &Model,
    ) -> Result<Uuid, SpecialistError> {
        if model.specialty() != self.0.specialty {
            return Err(StoreError::Conflict("Unexpected generation model").into());
        }
        specialist::reserve_media_in(tx, scope, &self.0, model).await
    }

    pub(crate) async fn settle(
        self,
        tx: &mut Tx<'_>,
        call: Uuid,
        outcome: MediaOutcome,
    ) -> Result<(), StoreError> {
        specialist::settle_media_in(tx, &self.0, call, outcome).await
    }
}

pub(crate) use avatar::{Call as ImageCall, Outcome as ImageOutcome};

/// Only dimensions, a retry marker and the prompt reference may reach the
/// image journal. The transport also holds credentials and source pixels.
pub(crate) async fn admit_image(
    tx: &mut Tx<'_>,
    model: &AvatarModel,
    target: i32,
    work: Option<WorkSource>,
    prompt: &str,
    preferred: Option<(u32, u32)>,
    selected: Option<(u32, u32)>,
    retry: bool,
) -> Result<ImageCall, SpecialistError> {
    let dimensions = |(width, height)| json!({"width":width,"height":height});
    let trace = json!({
        "preferred_size": preferred.map(dimensions),
        "selected_size": selected.map(dimensions),
        "retry_same_model_without_resolution": retry,
    });
    avatar::begin_in(tx, model, target, trace, prompt, work).await
}

/// Native duplex audio has no text attempts, transcript replay or tools.
/// A usable session includes the acknowledgement of its initial settings.
pub(crate) struct Realtime {
    pub model: String,
    pub voice: String,
    pub base: String,
    pub credential: String,
    pub instructions: String,
    pub greeting: String,
    pub input_transcription: Option<String>,
}

impl Realtime {
    fn settings(&self) -> Settings<'_> {
        Settings {
            model: &self.model,
            voice: Some(&self.voice),
            instructions: &self.instructions,
            tools: &[],
            output_audio: true,
            input_transcription: self.input_transcription.as_deref(),
        }
    }

    pub(crate) fn available(&self) -> bool {
        Session::available(&self.base, &self.credential, self.settings())
    }

    pub(crate) async fn connect(self) -> Result<Session, Error> {
        let mut session = Session::open(&self.base, &self.credential, self.settings()).await?;
        if !self.greeting.is_empty()
            && let Err(error) = session.request_response(Some(&self.greeting)).await
        {
            let _ = session.close().await;
            return Err(error);
        }
        Ok(session)
    }
}
