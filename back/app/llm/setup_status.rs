//! Configuration-only readiness. Model admission verifies actual access
//! separately. The voice probe checks credentials only in the calling scope.

use sqlx::PgConnection;

use super::provider_catalog::{by_code, by_endpoint};
use super::provider_signed;
use crate::core::params::{self, crypto::Encryption};

/// Realtime-only voices do not provide speech playback.
pub(crate) async fn speech_agents(
    db: &mut PgConnection,
    authors: &[i32],
) -> Result<Vec<i32>, sqlx::Error> {
    if authors.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_scalar(
        "SELECT a.id FROM public.agents a
         JOIN public.llms m ON m.id::text = substring(trim(a.voice) FROM '^tts:0*([1-9][0-9]*)$')
         JOIN public.llm_providers p ON p.id=m.llm_provider_id
         WHERE a.id=ANY($1) AND a.deleted_at IS NULL
           AND m.deleted_at IS NULL AND m.service_capabilities ? 'speech'
           AND p.deleted_at IS NULL AND p.is_active
           AND (p.provider_type='openai_compatible' OR
                coalesce(nullif(p.catalog_code,''),p.provider_type) IN
                ('azure-speech','elevenlabs','gemini','google-cloud-tts','huggingface'))
         ORDER BY a.id",
    )
    .bind(authors)
    .fetch_all(db)
    .await
}

pub(crate) async fn realtime_ready(
    db: &mut PgConnection,
    model: i32,
) -> Result<bool, sqlx::Error> {
    // Only the OpenAI API bridge registers full duplex native audio.
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.llms m JOIN public.llm_providers p
            ON p.id=m.llm_provider_id AND p.is_active AND p.deleted_at IS NULL
         WHERE m.id=$1 AND m.deleted_at IS NULL AND m.service_capabilities ? 'realtime_conversation'
           AND coalesce(nullif(p.catalog_code,''),p.provider_type)='openai-api')",
    )
    .bind(model)
    .fetch_one(db)
    .await
}

pub(crate) async fn transcription_ready(
    db: &mut PgConnection,
    profile: Option<i32>,
    encryption: Option<&Encryption>,
) -> Result<bool, sqlx::Error> {
    let profile = match profile {
        Some(id) => Some(id),
        None => super::profile_selection::current_profile_id(db).await?,
    };
    let provider = sqlx::query_as::<_, Transcription>(
        "SELECT p.catalog_code,p.provider_type,p.base_url,p.api_key
         FROM public.llm_profiles profile
         JOIN public.llms m ON m.id=profile.transcription_llm_id AND m.deleted_at IS NULL
         JOIN public.llm_providers p ON p.id=m.llm_provider_id AND p.is_active AND p.deleted_at IS NULL
         WHERE profile.id=$1",
    )
    .bind(profile)
    .fetch_optional(db)
    .await?;
    Ok(provider.is_some_and(|p| p.available(encryption)))
}

#[derive(sqlx::FromRow)]
struct Transcription {
    catalog_code: Option<String>,
    provider_type: String,
    base_url: String,
    api_key: Option<String>,
}

impl Transcription {
    fn available(&self, encryption: Option<&Encryption>) -> bool {
        let endpoint = self.base_url.trim().trim_end_matches('/');
        if endpoint.is_empty() {
            return false;
        }
        let code = self.catalog_code.as_deref().filter(|v| !v.is_empty());
        let profile = code.and_then(by_code).or_else(|| by_endpoint(endpoint));
        if let Some(profile) = profile {
            if !profile.capabilities.contains(&"transcription") {
                return false;
            }
            if profile.auth_type == "api_key"
                && !self.api_key.as_deref().is_some_and(|key| {
                    encryption.is_some_and(|cipher| {
                        params::reveal_managed_secret(cipher, key)
                            .is_ok_and(|plain| !plain.trim().is_empty())
                    })
                })
            {
                return false;
            }
        }
        self.provider_type == "openai_compatible"
            || matches!(
                code.unwrap_or(&self.provider_type),
                "elevenlabs" | "huggingface" | "openrouter"
            )
    }
}

pub(crate) async fn has_configured_chat_model(db: &mut PgConnection) -> Result<bool, sqlx::Error> {
    has_configured_chat_model_in(db, None).await
}

#[cfg(test)]
pub(in crate::app::llm) async fn has_configured_chat_model_for_provider(
    db: &mut PgConnection,
    id: i32,
) -> Result<bool, sqlx::Error> {
    has_configured_chat_model_in(db, Some(id)).await
}

async fn has_configured_chat_model_in(
    db: &mut PgConnection,
    provider_id: Option<i32>,
) -> Result<bool, sqlx::Error> {
    let providers: Vec<(Option<String>, String, String, bool, bool)> = sqlx::query_as(
        "SELECT provider.catalog_code, provider.provider_type, provider.base_url,
                COALESCE(provider.api_key <> '', false),
                COALESCE(provider.oauth_credentials <> '', false)
         FROM public.llm_providers provider
         WHERE provider.is_active AND provider.deleted_at IS NULL
           AND ($1::integer IS NULL OR provider.id = $1)
           AND EXISTS (
               SELECT FROM public.llms model
               WHERE model.llm_provider_id = provider.id AND model.deleted_at IS NULL
                 AND model.service_capabilities @> '[\"chat\"]'::jsonb
           )",
    )
    .bind(provider_id)
    .fetch_all(&mut *db)
    .await?;
    for (code, provider_type, endpoint, api_key, oauth) in &providers {
        if let Some(code) = code
            .as_deref()
            .filter(|code| provider_signed::is_signed_code(code))
        {
            if provider_signed::resolve(db, code)
                .await?
                .is_some_and(|profile| {
                    provider_signed::matches_connection(&profile, provider_type, endpoint)
                        && (!profile.requires_api_key() || *api_key)
                })
            {
                return Ok(true);
            }
            continue;
        }
        let builtin = code
            .as_deref()
            .and_then(by_code)
            .or_else(|| by_endpoint(endpoint));
        if let Some(profile) = builtin {
            let ready = match profile.auth_type {
                "api_key" => *api_key,
                "oauth_device" => *oauth,
                _ => true,
            };
            if ready {
                return Ok(true);
            }
            continue;
        }
        if match provider_signed::match_readiness_endpoint(db, endpoint).await? {
            provider_signed::EndpointMatch::Unique(profile) => {
                !profile.requires_api_key() || *api_key
            }
            provider_signed::EndpointMatch::Ambiguous => false,
            provider_signed::EndpointMatch::Absent => true,
        } {
            return Ok(true);
        }
    }
    Ok(false)
}
