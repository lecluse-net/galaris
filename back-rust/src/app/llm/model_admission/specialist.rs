//! Selection and fencing for the explicit specialist fields of an agent profile.
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{Postgres, Transaction};

use super::{
    AdmissionError, ConfiguredModel, ModelAccess, budget, check_provider_capacity,
    provider_credential,
};
use crate::{app::agent::contracts::InferenceError, core::params::crypto::Encryption};

pub(crate) mod avatar;

pub(in crate::app::llm) const PRIORITY: i32 = 0;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Specialty {
    AudioRead,
    VideoRead,
    SoundGenerate,
    MusicGenerate,
    VideoGenerate,
    ImageGenerate,
}

impl Specialty {
    fn field(self) -> &'static str {
        match self {
            Self::AudioRead => "audio_llm_id",
            Self::VideoRead => "video_llm_id",
            Self::SoundGenerate => "sound_generation_llm_id",
            Self::MusicGenerate => "music_generation_llm_id",
            Self::VideoGenerate => "video_generation_llm_id",
            Self::ImageGenerate => "image_llm_id",
        }
    }

    fn capability(self) -> &'static str {
        match self {
            Self::AudioRead => "audio_understanding",
            Self::VideoRead => "video_understanding",
            Self::SoundGenerate => "sound_generation",
            Self::MusicGenerate => "music_generation",
            Self::VideoGenerate => "video_generation",
            Self::ImageGenerate => "image_generation",
        }
    }

    pub(crate) fn purpose(self) -> &'static str {
        match self {
            Self::AudioRead => "multimedia.audio_read",
            Self::VideoRead => "multimedia.video_read",
            Self::SoundGenerate => "multimedia.sound_generate",
            Self::MusicGenerate => "multimedia.music_generate",
            Self::VideoGenerate => "multimedia.video_generate",
            Self::ImageGenerate => "image.generation",
        }
    }

    fn supports(self, provider: &str) -> bool {
        match self {
            Self::AudioRead | Self::VideoRead => matches!(provider, "openrouter" | "mammouth"),
            Self::MusicGenerate => matches!(provider, "openrouter" | "elevenlabs" | "sunoapi"),
            Self::SoundGenerate => matches!(provider, "elevenlabs" | "sunoapi"),
            Self::VideoGenerate => matches!(provider, "openrouter" | "byteplus"),
            Self::ImageGenerate => matches!(
                provider,
                "openai-api"
                    | "openai"
                    | "openai_compatible"
                    | "openrouter"
                    | "gemini"
                    | "huggingface"
            ),
        }
    }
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
    pub binding: Binding,
    pub provider_name: String,
    pub credential: String,
    pub(in crate::app::llm) provider_limit: i32,
}

#[derive(sqlx::FromRow)]
struct Selected {
    #[sqlx(flatten)]
    model: ConfiguredModel,
    provider_limit: i32,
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
    let profile: Option<i32> = sqlx::query_scalar(
        "SELECT a.profile_id FROM public.agents a JOIN public.users u ON u.id=a.user_id
         WHERE a.id=$1 AND a.deleted_at IS NULL AND u.is_active FOR SHARE OF a,u",
    )
    .bind(agent)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(MISSING)?;
    let llm_id = if let Some(frozen) = frozen {
        frozen.llm_id
    } else {
        let profile = match profile {
            Some(id) => id,
            None => sqlx::query_scalar::<_, Option<String>>(
                "SELECT value FROM public.params WHERE name='llm_profile_id' FOR SHARE",
            )
            .fetch_optional(&mut **tx)
            .await?
            .flatten()
            .and_then(|value| value.trim().parse::<i32>().ok())
            .ok_or(MISSING)?,
        };
        // Only a constant from Specialty is interpolated.
        sqlx::query_scalar::<_, Option<i32>>(&format!(
            "SELECT {} FROM public.llm_profiles WHERE id=$1 FOR SHARE",
            specialty.field()
        ))
        .bind(profile)
        .fetch_optional(&mut **tx)
        .await?
        .flatten()
        .ok_or(MISSING)?
    };
    let selected:Selected=sqlx::query_as(
        "SELECT m.id AS llm_id,m.llm_name AS model_name,m.code AS model_code,p.id AS provider_id,p.name AS provider_name,
         p.catalog_code,p.provider_type,p.base_url,p.api_key,NULLIF(p.oauth_credentials,'') IS NOT NULL AS has_oauth,
         p.user_id AS owner_id,p.subscription_acknowledged,m.is_subscription AS subscription,
         m.cost_per_input_token AS input_rate,m.cost_per_cached_input_token AS cached_input_rate,
         m.cost_per_output_token AS output_rate,
         COALESCE(p.max_concurrent_calls,CASE WHEN p.catalog_code IS NULL THEN 1 ELSE 10 END) AS provider_limit
         FROM public.llms m JOIN public.llm_providers p ON p.id=m.llm_provider_id
         WHERE m.id=$1 AND m.deleted_at IS NULL AND p.deleted_at IS NULL AND p.is_active
           AND (m.primary_capability=$2 OR m.service_capabilities ? $2 OR
             (m.primary_capability='chat' AND m.output_text
               AND (($2='audio_understanding' AND m.input_audio) OR ($2='video_understanding' AND m.input_video))))
         FOR NO KEY UPDATE OF p,m",
    ).bind(llm_id).bind(specialty.capability()).fetch_optional(&mut **tx).await?.ok_or(MISSING)?;
    let model = selected.model;
    model
        .subscription_access(ModelAccess::Scoped(requester))
        .map_err(AdmissionError::Inference)?;
    let code = model
        .catalog_code
        .clone()
        .unwrap_or_else(|| model.provider_type.clone());
    if !specialty.supports(&code) {
        return Err(MISSING);
    }
    super::super::provider_resources::safe_endpoint(&model.base_url).map_err(|_| MISSING)?;
    let binding = Binding {
        llm_id,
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
    if credential.trim().is_empty() {
        return Err(MISSING);
    }
    Ok(Model {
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
    )
    .await?;
    budget::admit(tx, requester, None).await
}
