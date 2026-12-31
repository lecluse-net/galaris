use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::{Postgres, Transaction};

use super::{AdmissionError, ConfiguredModel, ModelAccess, TokenPricing, provider_credential};
use crate::{app::inference::contracts::InferenceError, core::crypto::Encryption};

use crate::app::llm::profile_selection::lock_current_profile_id;
use super::super::{
    audio_transport::TranscriptionDriver,
    speech_transport::SpeechDriver, worker::arbitration::Ticket,
};

pub(in crate::app::inference) const PRIORITY: i32 = 0;
const UNCONFIGURED: AdmissionError = AdmissionError::Inference(InferenceError::ModelNotFound);

#[derive(Clone, Copy)]
pub(in crate::app::inference) enum AudioKind {
    Transcription,
    Speech,
}

impl AudioKind {
    pub fn purpose(self) -> &'static str {
        match self {
            Self::Transcription => "audio.transcription",
            Self::Speech => "audio.speech",
        }
    }
}

pub(in crate::app::inference) struct AdmittedAudio<Driver> {
    pub requester: i32,
    pub agent_id: Option<i32>,
    pub kind: AudioKind,
    pub llm_id: i32,
    pub provider_id: i32,
    pub provider_name: String,
    pub provider_code: Option<String>,
    pub model: String,
    pub pricing: TokenPricing,
    pub started_at: DateTime<Utc>,
    pub driver: Driver,
    pub ticket: Ticket,
}

pub(in crate::app::inference) use super::direct::PendingDirect as PendingAudio;

#[derive(sqlx::FromRow)]
struct Selected {
    #[sqlx(flatten)]
    model: ConfiguredModel,
    provider_limit: i32,
    resource_type: String,
    configuration: Value,
}

pub(in crate::app::inference) async fn admit_transcription_in(
    tx: &mut Transaction<'_, Postgres>,
    requester: i32,
    encryption: Option<&Encryption>,
    pending: &mut Option<PendingAudio>,
) -> Result<AdmittedAudio<TranscriptionDriver>, AdmissionError> {
    let own = sqlx::query_scalar::<_, Option<i32>>(
        "SELECT profile_id FROM public.user_llm_preferences WHERE user_id=$1 FOR SHARE",
    )
    .bind(requester)
    .fetch_optional(&mut **tx)
    .await?
    .flatten();
    admit_profile_transcription(tx, requester, own, encryption, pending).await
}

/// Chat dictation uses the room agent's profile, never a personal override.
/// The caller has already locked the authenticated user's Chat grants.
pub(in crate::app::inference) async fn admit_chat_dictation_in(
    tx: &mut Transaction<'_, Postgres>,
    requester: i32,
    agent: i32,
    encryption: Option<&Encryption>,
) -> Result<AdmittedAudio<TranscriptionDriver>, AdmissionError> {
    let (_, profile) = crate::app::agent::lock_active_profile(tx, agent)
        .await?
        .ok_or(UNCONFIGURED)?;
    // Never queue a recording while retaining the Chat room locks.
    let mut pending = None;
    let mut model =
        admit_profile_transcription(tx, requester, profile, encryption, &mut pending).await?;
    model.agent_id = Some(agent);
    Ok(model)
}

async fn admit_profile_transcription(
    tx: &mut Transaction<'_, Postgres>,
    requester: i32,
    profile: Option<i32>,
    encryption: Option<&Encryption>,
    pending: &mut Option<PendingAudio>,
) -> Result<AdmittedAudio<TranscriptionDriver>, AdmissionError> {
    let profile = match profile {
        Some(id) => Some(id),
        None => lock_current_profile_id(tx).await?,
    };
    let selected = select(
        tx,
        requester,
        Selection::TranscriptionProfile(profile.ok_or(UNCONFIGURED)?),
    )
    .await?;
    let driver = selected.transcription(requester, encryption)?;
    selected
        .admit(tx, requester, AudioKind::Transcription, driver, pending)
        .await
}

pub(in crate::app::inference) async fn admit_speech_in(
    tx: &mut Transaction<'_, Postgres>,
    requester: i32,
    encryption: Option<&Encryption>,
    pending: &mut Option<PendingAudio>,
) -> Result<AdmittedAudio<SpeechDriver>, AdmissionError> {
    let selected = select(tx, requester, Selection::PersonalVoice).await?;
    admit_voice(tx, requester, selected, encryption, pending).await
}

/// Only the authenticated message author's persisted TTS selection can be
/// used. A missing voice never falls back to the reader's personal voice.
pub(in crate::app::inference) async fn admit_chat_speech_in(
    tx: &mut Transaction<'_, Postgres>,
    requester: i32,
    agent: i32,
    encryption: Option<&Encryption>,
) -> Result<AdmittedAudio<SpeechDriver>, AdmissionError> {
    let selected = select(tx, requester, Selection::AgentVoice(agent)).await?;
    let mut pending = None;
    let mut audio = admit_voice(tx, requester, selected, encryption, &mut pending).await?;
    audio.agent_id = Some(agent);
    Ok(audio)
}

async fn admit_voice(
    tx: &mut Transaction<'_, Postgres>,
    requester: i32,
    selected: Selected,
    encryption: Option<&Encryption>,
    pending: &mut Option<PendingAudio>,
) -> Result<AdmittedAudio<SpeechDriver>, AdmissionError> {
    let driver = selected.speech(requester, encryption)?;
    selected
        .admit(tx, requester, AudioKind::Speech, driver, pending)
        .await
}

enum Selection {
    TranscriptionProfile(i32),
    PersonalVoice,
    AgentVoice(i32),
}

async fn select(
    tx: &mut Transaction<'_, Postgres>,
    requester: i32,
    selection: Selection,
) -> Result<Selected, AdmissionError> {
    load(tx, requester, selection, true)
        .await?
        .ok_or(UNCONFIGURED)
}

async fn load(
    db: &mut sqlx::PgConnection,
    requester: i32,
    selection: Selection,
    lock: bool,
) -> Result<Option<Selected>, sqlx::Error> {
    let locks = if lock {
        "FOR NO KEY UPDATE OF p, m FOR SHARE OF source"
    } else {
        ""
    };
    // All interpolated SQL is selected by the operation, never supplied by a caller.
    let (selector, source, constraint, cap) = match selection {
        Selection::TranscriptionProfile(profile) => (
            profile,
            "public.llm_profiles source JOIN public.llms m ON m.id=source.transcription_llm_id",
            "source.id=$1 AND m.resource_type='model'",
            "transcription",
        ),
        Selection::PersonalVoice => (
            requester,
            "public.user_llm_preferences source JOIN public.llms m ON m.id=source.voice_llm_id",
            "source.user_id=$1 AND source.voice_mode='tts' AND m.resource_type IN ('model','voice')",
            "speech",
        ),
        Selection::AgentVoice(agent) => (
            agent,
            "public.agents source JOIN public.llms m
             ON m.id::text=substring(trim(source.voice) FROM '^tts:0*([1-9][0-9]*)$')",
            "source.id=$1 AND source.deleted_at IS NULL AND m.resource_type IN ('model','voice')",
            "speech",
        ),
    };
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT m.id AS llm_id, m.llm_name AS model_name, m.code AS model_code,
                p.id AS provider_id, p.name AS provider_name, p.catalog_code, p.provider_type,
                p.base_url, p.api_key, NULLIF(p.oauth_credentials, '') IS NOT NULL AS has_oauth,
                p.user_id AS owner_id, p.subscription_acknowledged, m.is_subscription AS subscription,
                m.cost_per_input_token AS input_rate, m.cost_per_cached_input_token AS cached_input_rate,
                m.cost_per_output_token AS output_rate, m.resource_type, p.configuration,
                COALESCE(p.max_concurrent_calls, CASE WHEN p.provider_type = ANY($4) OR p.catalog_code IS NULL
                    THEN 1 ELSE 10 END) AS provider_limit
         FROM {source} JOIN public.llm_providers p ON p.id=m.llm_provider_id
         WHERE {constraint} AND m.deleted_at IS NULL AND p.deleted_at IS NULL AND p.is_active
           AND m.service_capabilities ? $2 AND (p.user_id IS NULL OR p.user_id=$3)
         {locks}",
    ))).bind(selector).bind(cap).bind(requester)
        .bind(crate::app::llm::provider_catalog::MANAGED_TYPES.as_slice()).fetch_optional(db).await
}

impl Selected {
    fn speech(
        &self,
        requester: i32,
        encryption: Option<&Encryption>,
    ) -> Result<SpeechDriver, AdmissionError> {
        let key = self.credential(requester, encryption)?;
        let model = &self.model;
        SpeechDriver::new(
            &model.base_url,
            &model.provider_type,
            model.catalog_code.as_deref(),
            &model.model_name,
            &self.resource_type,
            &self.configuration,
            key,
        )
        .map_err(AdmissionError::Inference)
    }

    fn transcription(
        &self,
        requester: i32,
        encryption: Option<&Encryption>,
    ) -> Result<TranscriptionDriver, AdmissionError> {
        let key = self.credential(requester, encryption)?;
        let model = &self.model;
        TranscriptionDriver::new(
            &model.base_url,
            &model.provider_type,
            model.catalog_code.as_deref(),
            &model.model_name,
            key,
        )
        .map_err(AdmissionError::Inference)
    }

    fn credential(
        &self,
        requester: i32,
        encryption: Option<&Encryption>,
    ) -> Result<String, AdmissionError> {
        if self.model.signed_code().is_some() {
            return Err(UNCONFIGURED);
        }
        self.model
            .credential_access(ModelAccess::Scoped(Some(requester)))
            .map_err(AdmissionError::Inference)?;
        provider_credential(self.model.api_key.as_deref(), encryption)
            .map_err(AdmissionError::Inference)
    }

    async fn admit<Driver>(
        self,
        tx: &mut Transaction<'_, Postgres>,
        requester: i32,
        kind: AudioKind,
        driver: Driver,
        pending: &mut Option<PendingAudio>,
    ) -> Result<AdmittedAudio<Driver>, AdmissionError> {
        let model = self.model;
        let (ticket, started_at) = PendingAudio::admit(
            pending,
            tx,
            requester,
            &model,
            serde_json::json!([self.resource_type, self.configuration]),
            PRIORITY,
            self.provider_limit,
        )
        .await?;
        let provider_code = model.catalog_code.or_else(|| {
            (model.provider_type != "openai_compatible").then_some(model.provider_type)
        });
        Ok(AdmittedAudio {
            requester,
            agent_id: None,
            kind,
            llm_id: model.llm_id,
            provider_id: model.provider_id,
            provider_name: model.provider_name,
            provider_code,
            model: model.model_name,
            started_at,
            driver,
            ticket,
            pricing: model.pricing,
        })
    }
}

pub(crate) async fn pipeline_ready(
    db: &mut sqlx::PgConnection,
    requester: i32,
    agent: i32,
    profile: Option<i32>,
    encryption: Option<&Encryption>,
) -> Result<bool, sqlx::Error> {
    let profile = match profile {
        Some(id) => id,
        None => match crate::app::llm::profile_selection::current_profile_id(db).await? {
            Some(id) => id,
            None => return Ok(false),
        },
    };
    let Some(voice) = load(db, requester, Selection::AgentVoice(agent), false).await? else {
        return Ok(false);
    };
    if voice.speech(requester, encryption).is_err() {
        return Ok(false);
    }
    let Some(stt) = load(
        db,
        requester,
        Selection::TranscriptionProfile(profile),
        false,
    )
    .await?
    else {
        return Ok(false);
    };
    if stt.transcription(requester, encryption).is_err() {
        return Ok(false);
    }
    let Some(text) = crate::app::llm::profile_selection::lock_text_model(db, profile, false).await? else {
        return Ok(false);
    };
    let reply = match super::configured_model_in(db, text.id, Some(requester)).await {
        Ok(model) => model,
        Err(InferenceError::Storage) => return Err(sqlx::Error::Protocol("Voice model lookup failed".into())),
        Err(_) => return Ok(false),
    };
    let access = ModelAccess::AuthenticatedDirect { user_id: requester, refresh_oauth: false };
    Ok(match reply.credential_access(access) {
        Ok(Some(_)) => encryption.is_some(),
        Ok(None) => reply.signed_code().is_none() && reply.text_protocol().is_ok()
            && provider_credential(reply.api_key.as_deref(), encryption).is_ok(),
        Err(_) => false,
    })
}
