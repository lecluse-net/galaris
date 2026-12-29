//! Selection and fencing for the explicit specialist fields of an agent profile.
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{Postgres, Transaction};

use super::{
    AdmissionError, ConfiguredModel, ModelAccess, budget, check_provider_capacity,
    provider_credential,
};
use crate::{app::harness::contracts::InferenceError, core::params::crypto::Encryption};

pub(crate) mod avatar;
mod transcript;

pub(in crate::app::llm) const PRIORITY: i32 = 0;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Specialty {
    DreamSummary,
    DreamDocument,
    AudioSegment,
    AudioFinal,
    Transcription,
    ImageRead,
    AudioRead,
    VideoRead,
    SoundGenerate,
    MusicGenerate,
    ImageGenerate,
}

impl Specialty {
    fn field(self) -> &'static str {
        match self {
            Self::DreamSummary => "text_ultra_low_llm_id",
            Self::DreamDocument => "document_llm_id",
            Self::AudioSegment | Self::AudioFinal => "text_standard_llm_id",
            Self::Transcription => "transcription_llm_id",
            Self::ImageRead => "vision_llm_id",
            Self::AudioRead => "audio_llm_id",
            Self::VideoRead => "video_llm_id",
            Self::SoundGenerate => "sound_generation_llm_id",
            Self::MusicGenerate => "music_generation_llm_id",
            Self::ImageGenerate => "image_llm_id",
        }
    }

    fn capability(self) -> &'static str {
        match self {
            Self::DreamSummary | Self::AudioSegment | Self::AudioFinal => "chat",
            Self::DreamDocument => "document",
            Self::Transcription => "transcription",
            Self::ImageRead => "vision",
            Self::AudioRead => "audio_understanding",
            Self::VideoRead => "video_understanding",
            Self::SoundGenerate => "sound_generation",
            Self::MusicGenerate => "music_generation",
            Self::ImageGenerate => "image_generation",
        }
    }

    pub(crate) fn purpose(self) -> &'static str {
        match self {
            Self::DreamSummary => "dream_attachment_summary",
            Self::DreamDocument => "dream_attachment_document",
            Self::AudioSegment => "audio.segment_summary",
            Self::AudioFinal => "audio.final_synthesis",
            Self::Transcription => "audio.transcription",
            Self::ImageRead => "image.analysis",
            Self::AudioRead => "multimedia.audio_read",
            Self::VideoRead => "multimedia.video_read",
            Self::SoundGenerate => "multimedia.sound_generate",
            Self::MusicGenerate => "multimedia.music_generate",
            Self::ImageGenerate => "image.generation",
        }
    }

    fn supports(self, provider: &str) -> bool {
        match self {
            Self::DreamSummary | Self::DreamDocument | Self::AudioSegment | Self::AudioFinal => matches!(
                provider,
                "openai_compatible" | "openrouter" | "mammouth" | "openai-api"
            ),
            Self::Transcription => matches!(
                provider,
                "openrouter"
                    | "openai_compatible"
                    | "openai"
                    | "openai-api"
                    | "huggingface"
                    | "groq"
                    | "elevenlabs"
            ),
            Self::ImageRead | Self::AudioRead | Self::VideoRead => {
                matches!(
                    provider,
                    "openrouter" | "mammouth" | "openai-api" | "openai" | "openai_compatible"
                )
            }
            Self::MusicGenerate => matches!(provider, "openrouter" | "elevenlabs" | "sunoapi"),
            Self::SoundGenerate => matches!(provider, "elevenlabs" | "sunoapi"),
            Self::ImageGenerate => matches!(
                provider,
                "openai-api"
                    | "openai"
                    | "openai_compatible"
                    | "openrouter"
                    | "gemini"
                    | "huggingface"
                    | "mammouth"
                    | "fireworks"
            ),
        }
    }
}

#[test]
fn specialist_selection_keeps_the_available_catalogue_transports() {
    assert!(Specialty::Transcription.supports("groq"));
    assert!(Specialty::Transcription.supports("huggingface"));
    assert!(Specialty::ImageGenerate.supports("mammouth"));
    assert!(!Specialty::Transcription.supports("mammouth"));
}

/// Frozen provider identity. It intentionally contains no secret or request content.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(crate) struct Binding {
    pub llm_id: i32,
    pub provider_id: i32,
    pub provider_code: String,
    pub provider_base_url: String,
    pub model: String,
}

pub(crate) struct Model {
    specialty: Specialty,
    pricing: super::TokenPricing,
    /// Keep PostgreSQL's number representation for existing approval digests.
    pub(crate) pricing_snapshot: serde_json::Value,
    pub binding: Binding,
    pub provider_name: String,
    pub credential: String,
    pub(in crate::app::llm) provider_limit: i32,
}

#[derive(sqlx::FromRow)]
struct Selected {
    #[sqlx(flatten)]
    model: ConfiguredModel,
    pricing_snapshot: serde_json::Value,
    provider_limit: i32,
}

/// Only batched queries have a requested position. Portrait selection
/// reads the same model and pricing fields directly from a single row.
#[derive(sqlx::FromRow)]
struct BatchSelection {
    ordinal: i64,
    #[sqlx(flatten)]
    selected: Selected,
}

const MISSING: AdmissionError = AdmissionError::Inference(InferenceError::ModelNotFound);
const CHANGED: AdmissionError = AdmissionError::Inference(InferenceError::Unavailable(
    "The admitted specialist model or provider changed",
));

/// Use the agent's profile (or the configured default) at admission only.
/// A resumed operation must pass the binding that was frozen at admission.
pub(crate) async fn select_in(
    tx: &mut Transaction<'_, Postgres>,
    encryption: Option<&Encryption>,
    agent: i32,
    requester: Option<i32>,
    specialty: Specialty,
    frozen: Option<&Binding>,
) -> Result<Model, AdmissionError> {
    let (_, profile) = crate::app::agent::lock_active_profile(tx, agent)
        .await?
        .ok_or(MISSING)?;
    select_profile_in(tx, encryption, profile, requester, specialty, frozen).await
}

/// Human-owned attachments use the configured default profile. An agent
/// chosen for browsing does not supply another owner's model credentials.
pub(crate) async fn select_dream_in(
    tx: &mut Transaction<'_, Postgres>,
    encryption: Option<&Encryption>,
    owner: Option<i32>,
    requester: i32,
    specialty: Specialty,
) -> Result<Model, AdmissionError> {
    match owner {
        Some(agent) => select_in(tx, encryption, agent, Some(requester), specialty, None).await,
        None => select_profile_in(tx, encryption, None, Some(requester), specialty, None).await,
    }
}

async fn select_profile_in(
    tx: &mut Transaction<'_, Postgres>,
    encryption: Option<&Encryption>,
    profile: Option<i32>,
    requester: Option<i32>,
    specialty: Specialty,
    frozen: Option<&Binding>,
) -> Result<Model, AdmissionError> {
    let ids = if let Some(binding) = frozen {
        vec![Some(binding.llm_id)]
    } else {
        profile_models(tx, profile, &[specialty]).await?
    };
    if ids.first().copied().flatten().is_none() {
        return Err(MISSING);
    }
    let row = lock_models(tx, &ids, &[specialty]).await?.pop().ok_or(MISSING)?;
    checked_model(row.selected, encryption, requester, specialty, frozen)
}

/// Discover a set of operations under the caller's live authority. Return only
/// bindings, in request order. Execution rechecks the exact same predicates.
pub(crate) async fn eligible_models_in(
    tx: &mut Transaction<'_, Postgres>,
    encryption: &Encryption,
    agent: i32,
    manager: i32,
    specialties: &[Specialty],
) -> Result<Vec<Option<Binding>>, sqlx::Error> {
    let mut bindings = vec![None; specialties.len()];
    if specialties.is_empty() {
        return Ok(bindings);
    }
    let Some((_, profile)) = crate::app::agent::lock_active_profile(tx, agent).await? else {
        return Ok(bindings);
    };
    let ids = profile_models(tx, profile, specialties).await?;
    if ids.iter().any(Option::is_some) {
        for row in lock_models(tx, &ids, specialties).await? {
            let index = (row.ordinal - 1) as usize;
            bindings[index] = checked_model(
                row.selected, Some(encryption), Some(manager), specialties[index], None,
            ).ok().map(|model| model.binding);
        }
    }
    Ok(bindings)
}

async fn profile_models(
    tx: &mut Transaction<'_, Postgres>,
    profile: Option<i32>,
    specialties: &[Specialty],
) -> Result<Vec<Option<i32>>, sqlx::Error> {
    let profile = match profile {
        Some(id) => Some(id),
        None => super::super::profile_selection::lock_current_profile_id(tx).await?,
    };
    let Some(profile) = profile else {
        return Ok(Vec::new());
    };
    // Column names come exclusively from the closed specialty catalogue.
    let fields = specialties.iter().map(|s| s.field()).collect::<Vec<_>>().join(",");
    Ok(sqlx::query_scalar(&format!(
        "SELECT ARRAY[{fields}] FROM public.llm_profiles WHERE id=$1 FOR SHARE"
    ))
    .bind(profile)
    .fetch_optional(&mut **tx)
    .await?
    .unwrap_or_default())
}

async fn lock_models(
    tx: &mut Transaction<'_, Postgres>,
    ids: &[Option<i32>],
    specialties: &[Specialty],
) -> Result<Vec<BatchSelection>, sqlx::Error> {
    sqlx::query_as(
        "SELECT q.ordinal,m.id AS llm_id,m.llm_name AS model_name,m.code AS model_code,p.id AS provider_id,p.name AS provider_name,
         p.catalog_code,p.provider_type,p.base_url,p.api_key,NULLIF(p.oauth_credentials,'') IS NOT NULL AS has_oauth,
         p.user_id AS owner_id,p.subscription_acknowledged,m.is_subscription AS subscription,
         m.cost_per_input_token AS input_rate,m.cost_per_cached_input_token AS cached_input_rate,
         m.cost_per_output_token AS output_rate,
         jsonb_build_array(m.cost_per_input_token,m.cost_per_cached_input_token,m.cost_per_output_token) AS pricing_snapshot,
         COALESCE(p.max_concurrent_calls,CASE WHEN p.catalog_code IS NULL THEN 1 ELSE 10 END) AS provider_limit
         FROM unnest($1::integer[],$2::text[]) WITH ORDINALITY AS q(llm_id,capability,ordinal)
         JOIN public.llms m ON m.id=q.llm_id
         JOIN public.llm_providers p ON p.id=m.llm_provider_id
         WHERE m.deleted_at IS NULL AND p.deleted_at IS NULL AND p.is_active
           AND (q.capability<>'vision' OR (m.input_image AND m.input_text AND m.output_text))
           AND (q.capability<>'chat' OR (m.input_text AND m.output_text AND p.provider_type='openai_compatible'
             AND p.user_id IS NULL))
           AND (q.capability<>'document' OR (m.input_file AND m.output_text AND p.provider_type='openai_compatible'
             AND p.user_id IS NULL))
           AND (q.capability='document' OR m.primary_capability=q.capability OR m.service_capabilities ? q.capability OR
             (m.primary_capability='chat' AND m.output_text
               AND ((q.capability='vision' AND m.input_image) OR (q.capability='audio_understanding' AND m.input_audio) OR (q.capability='video_understanding' AND m.input_video))))
         ORDER BY p.id,m.id FOR NO KEY UPDATE OF p,m",
    )
    .bind(ids)
    .bind(specialties.iter().map(|s| s.capability()).collect::<Vec<_>>())
    .fetch_all(&mut **tx)
    .await
}


fn checked_model(
    selected: Selected,
    encryption: Option<&Encryption>,
    requester: Option<i32>,
    specialty: Specialty,
    frozen: Option<&Binding>,
) -> Result<Model, AdmissionError> {
    let model = selected.model;
    model
        .credential_access(ModelAccess::Scoped(requester))
        .map_err(AdmissionError::Inference)?;
    let code = model
        .catalog_code
        .clone()
        .unwrap_or_else(|| model.provider_type.clone());
    // A named catalogue entry can use the same chat-completions protocol
    // as a custom vision endpoint. Keep its identity for billing and replay.
    if !specialty.supports(&code)
        && !(specialty == Specialty::ImageRead && model.provider_type == "openai_compatible")
    {
        return Err(MISSING);
    }
    super::super::provider_resources::safe_endpoint(&model.base_url).map_err(|_| MISSING)?;
    let binding = Binding {
        llm_id: model.llm_id,
        provider_id: model.provider_id,
        provider_code: code,
        provider_base_url: model.base_url.clone(),
        model: model.model_name,
    };
    if frozen.is_some_and(|frozen| frozen != &binding) {
        return Err(CHANGED);
    }
    let credential = provider_credential(model.api_key.as_deref(), encryption)
        .map_err(AdmissionError::Inference)?;
    Ok(Model {
        specialty,
        pricing_snapshot: selected.pricing_snapshot,
        pricing: model.pricing,
        binding,
        provider_name: model.provider_name,
        credential,
        provider_limit: selected.provider_limit,
    })
}

pub(in crate::app::llm) async fn reserve_in(
    tx: &mut Transaction<'_, Postgres>,
    requester: Option<i32>,
    model: &Model,
) -> Result<DateTime<Utc>, AdmissionError> {
    check_provider_capacity(
        tx,
        model.binding.provider_id,
        PRIORITY,
        model.provider_limit,
        // Both normal and avatar selection require scoped API-key access.
        // credential_access rejects any shared Codex account.
        false,
    )
    .await?;
    budget::admit(tx, requester, None).await
}

impl Model {
    pub(crate) fn transport_code(&self) -> &str {
        let code = self.binding.provider_code.as_str();
        if self.specialty == Specialty::ImageRead && !self.specialty.supports(code) {
            "openai_compatible"
        } else {
            code
        }
    }

    pub(crate) fn specialty(&self) -> Specialty {
        self.specialty
    }

    pub(crate) async fn transcribe(
        &self,
        bytes: Vec<u8>,
        language: String,
    ) -> Result<(String, Option<f64>), crate::app::harness::contracts::InferenceError> {
        use super::super::audio_transport::{AudioFormat, Dictation, TranscriptionDriver};
        let code = self.binding.provider_code.as_str();
        let kind = if matches!(code, "openai" | "openai-api" | "groq") {
            "openai_compatible"
        } else {
            code
        };
        let driver = TranscriptionDriver::new(
            &self.binding.provider_base_url,
            kind,
            Some(code),
            &self.binding.model,
            self.credential.clone(),
        )?;
        let transcript = driver
            .run(Dictation {
                bytes,
                format: AudioFormat::Mp3,
                language,
            })
            .await?;
        Ok((transcript.text, self.pricing.cost(&transcript.usage)))
    }
}
