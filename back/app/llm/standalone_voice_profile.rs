//! Resolve a response-only Browser Voice turn before its first physical slot.
//! A live qualified route owns its round's single submission.
//! Only a locally proved inactive DeepSeek Chat route may choose the
//! established plain OpenAI Responses lane. No provider error re-enters it.

use galaris_database::{Error, Postgres, Row, Transaction, query, query_scalar};
use reqwest::header::HeaderValue;

use super::{Model, model, voice_failover};
use crate::standalone_responses::{
    qualified_voice_anthropic_chat, qualified_voice_deepseek, qualified_voice_gemini,
    qualified_voice_huggingface, qualified_voice_mistral, qualified_voice_openai_reasoning, qualified_voice_perplexity,
};

type Tx<'a> = Transaction<'a, Postgres>;

const REASON: &str = "primary_provider_inactive_before_submission";

pub(super) struct Fallback {
    pub(super) from: i32,
    pub(super) profile: i32,
}

impl Fallback {
    pub(super) fn reason(&self) -> &'static str {
        REASON
    }
}

/// Can be inspected before admitting a call. A round separately resolves it
/// under DB locks immediately before taking its unique physical receipt.
pub struct Selected {
    pub(super) model: Model,
    pub(super) credential: String,
    pub(super) fallback: Option<Fallback>,
    pub(super) transport: Transport,
    pub(super) pending: Option<Pending>,
}

pub(super) struct Pending {
    pub(super) model: Model,
    pub(super) credential: String,
    pub(super) route: voice_failover::Route,
}

#[derive(Clone, Copy)]
pub(super) enum Transport {
    OpenAi,
    OpenAiReasoning,
    DeepSeek,
    Gemini,
    AnthropicChat,
    HuggingFace,
    Perplexity,
    Mistral,
}

impl Selected {
    pub fn model_id(&self) -> i32 {
        self.model.id
    }

    pub fn model_code(&self) -> &str {
        &self.model.code
    }

    pub fn supports_http_failover(&self) -> bool {
        self.pending.is_some()
    }
}

fn authorize(
    model: Model,
    fallback: Option<Fallback>,
    transport: Transport,
    open_credential: &impl Fn(&str) -> Option<String>,
) -> Option<Selected> {
    let credential = open_credential(&model.encrypted_key)?;
    let credential = credential.trim().to_owned();
    if credential.is_empty() || HeaderValue::from_str(&format!("Bearer {credential}")).is_err() {
        return None;
    }
    Some(Selected { model, credential, fallback, transport, pending:None })
}

async fn select_mistral(
    tx: &mut Tx<'_>, primary: i32, secondary: i32, lock: bool, open_credential: &impl Fn(&str) -> Option<String>,
) -> Result<Option<Selected>, Error> {
    if primary == secondary { return Ok(None); }
    let row = query(&format!(
        "SELECT l.id,l.code,l.llm_name,l.input_image,l.cost_per_input_token,l.cost_per_cached_input_token,
                l.cost_per_output_token,p.id AS provider,p.name,p.base_url,p.api_key,p.is_active,f.text_low_reasoning_effort
           FROM public.llm_profiles f JOIN public.llms l ON l.id=f.text_low_llm_id
           JOIN public.llm_providers p ON p.id=l.llm_provider_id
          WHERE f.id=$1 AND l.deleted_at IS NULL AND l.resource_type='model'
            AND l.primary_capability='chat' AND NOT l.is_subscription AND l.input_text AND l.output_text
            AND p.catalog_code='mistral' AND l.llm_name=$2 AND p.provider_type='openai_compatible'
            AND p.deleted_at IS NULL AND p.user_id IS NULL AND p.oauth_credentials IS NULL AND p.configuration='{{}}'::jsonb {}",
        if lock { "FOR NO KEY UPDATE OF p FOR SHARE OF f,l" } else { "" },
    )).bind(primary).bind(voice_failover::MISTRAL).fetch_optional(&mut **tx).await?;
    let Some(row) = row else { return Ok(None); };
    let from = row.try_get("id")?;
    let name: String = row.try_get("llm_name")?;
    let base_url: String = row.try_get("base_url")?;
    if !qualified_voice_mistral(&base_url, &name, row.try_get("text_low_reasoning_effort")?) {
        return Ok(None);
    }
    let Some(backup) = model(tx, Some(secondary), lock).await?.filter(|m| m.name == voice_failover::OPENAI && m.id != from)
        else { return Ok(None); };
    if !row.try_get::<bool, _>("is_active")? {
        return Ok(authorize(backup, Some(Fallback { from, profile:secondary }), Transport::OpenAi, open_credential));
    }
    let Some(encrypted_key) = row.try_get("api_key")? else { return Ok(None); };
    let model = Model { id:from, code:row.try_get("code")?, encrypted_key, name, base_url,
        input_image:row.try_get("input_image")?, provider_id:row.try_get("provider")?, closed_chat:None,
        provider_name:row.try_get("name")?, rates:[row.try_get("cost_per_input_token")?,
            row.try_get("cost_per_cached_input_token")?,row.try_get("cost_per_output_token")?] };
    let route = voice_failover::Route::freeze(primary, &model, secondary, &backup);
    let (Some(mut selected), Some(backup)) = (authorize(model, None, Transport::Mistral, open_credential),
        authorize(backup, None, Transport::OpenAi, open_credential)) else { return Ok(None); };
    selected.pending = Some(Pending { model:backup.model, credential:backup.credential, route });
    Ok(Some(selected))
}

pub async fn select(
    tx: &mut Tx<'_>,
    agent: i32,
    lock: bool,
    open_credential: impl Fn(&str) -> Option<String>,
) -> Result<Option<Selected>, Error> {
    let profiles = query(if lock {
        "SELECT profile_id,fallback_profile_id FROM public.agents
           WHERE id=$1 AND deleted_at IS NULL AND agent_driver='internal' FOR SHARE"
    } else {
        "SELECT profile_id,fallback_profile_id FROM public.agents
           WHERE id=$1 AND deleted_at IS NULL AND agent_driver='internal'"
    }).bind(agent).fetch_optional(&mut **tx).await?;
    let Some(profiles) = profiles else { return Ok(None) };
    let explicit_fallback: Option<i32> = profiles.try_get("fallback_profile_id")?;
    let explicit_primary: Option<i32> = profiles.try_get("profile_id")?;
    let primary = match explicit_primary {
        Some(profile) => Some(profile),
        None => query_scalar::<_, String>(if lock {
            "SELECT btrim(value) FROM public.params WHERE name=$1 AND value IS NOT NULL FOR SHARE"
        } else {
            "SELECT btrim(value) FROM public.params WHERE name=$1 AND value IS NOT NULL"
        }).bind(crate::dbadmin::CURRENT_PARAM).fetch_optional(&mut **tx).await?
            .and_then(|value| value.parse::<i32>().ok()),
    };
    let Some(primary) = primary else { return Ok(None) };
    if explicit_primary.is_some() && let Some(secondary) = explicit_fallback
        && let Some(selected) = select_mistral(tx, primary, secondary, lock, &open_credential).await?
    {
        return Ok(Some(selected));
    }
    // Keep the existing plain OpenAI lane for agents without an explicit
    // secondary. Do not silently remove an existing profile preference.
    if explicit_fallback.is_none()
        && let Some(live) = model(tx, Some(primary), lock).await?
    {
        return Ok(authorize(live, None, Transport::OpenAi, &open_credential));
    }

    // Take the singleton fallback lock before locking the candidate profile.
    // A profile deletion can already hold the exclusive lock while waiting
    // to clear this Agent's FK, so do not wait with the Agent row locked.
    // The probe cannot authorize a profile that changes to a fenced provider later.
    let mut direct_responses_fenced = !lock;
    if lock && explicit_primary.is_some() && explicit_fallback.is_none() {
        direct_responses_fenced = query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT FROM public.llm_profiles f JOIN public.llms l ON l.id=f.text_low_llm_id
                              JOIN public.llm_providers p ON p.id=l.llm_provider_id
                             WHERE f.id=$1 AND p.catalog_code IN ('huggingface','perplexity'))",
        ).bind(primary).fetch_one(&mut **tx).await?;
        if direct_responses_fenced
            && !query_scalar::<_, bool>("SELECT pg_try_advisory_xact_lock_shared(hashtext('app.llm.default-fallback-profile'))")
                .fetch_one(&mut **tx).await?
        {
            return Ok(None);
        }
    }
    let chat = query(&format!(
        "SELECT l.id,l.code,l.llm_name,l.input_image,l.cost_per_input_token,l.cost_per_cached_input_token,
                l.cost_per_output_token,p.id AS provider,p.name,p.base_url,p.api_key,p.is_active,
                p.catalog_code,f.text_low_reasoning_effort
           FROM public.llm_profiles f JOIN public.llms l ON l.id=f.text_low_llm_id
           JOIN public.llm_providers p ON p.id=l.llm_provider_id
          WHERE f.id=$1 AND l.deleted_at IS NULL AND l.resource_type='model'
            AND l.primary_capability='chat' AND NOT l.is_subscription AND l.input_text AND l.output_text
            AND (p.catalog_code='gemini' OR (p.catalog_code='openai-api' AND l.llm_name='gpt-5.4')
              OR (p.catalog_code='anthropic-api' AND l.llm_name='claude-sonnet-4-6')
              OR (p.catalog_code='huggingface' AND l.llm_name='openai/gpt-oss-120b')
              OR (p.catalog_code='perplexity' AND l.llm_name='openai/gpt-5.6-luna')
              OR (p.catalog_code='deepseek' AND l.llm_name IN ('deepseek-v4-pro','deepseek-chat')))
            AND p.provider_type='openai_compatible' AND p.deleted_at IS NULL
            AND p.user_id IS NULL AND p.oauth_credentials IS NULL AND p.configuration='{{}}'::jsonb {}",
        if lock { "FOR NO KEY UPDATE OF p FOR SHARE OF f,l" } else { "" },
    )).bind(primary).fetch_optional(&mut **tx).await?;
    let Some(chat) = chat else { return Ok(None) };
    let from: i32 = chat.try_get("id")?;
    let name: String = chat.try_get("llm_name")?;
    let base_url: String = chat.try_get("base_url")?;
    let effort = chat.try_get("text_low_reasoning_effort")?;
    let (transport, qualified) = match chat.try_get::<&str, _>("catalog_code")? {
        "deepseek" => (Transport::DeepSeek, qualified_voice_deepseek(&base_url, &name, effort)),
        // The qualified Gemini route must be explicitly assigned, and is
        // neither a donor nor a target of the existing DeepSeek fallback.
        "gemini" if explicit_primary.is_some() && explicit_fallback.is_none() =>
            (Transport::Gemini, qualified_voice_gemini(&base_url, &name, effort)),
        "openai-api" if explicit_primary.is_some() && explicit_fallback.is_none() =>
            (Transport::OpenAiReasoning, qualified_voice_openai_reasoning(&base_url, &name, effort)),
        "anthropic-api" if explicit_primary.is_some() && explicit_fallback.is_none() =>
            (Transport::AnthropicChat, qualified_voice_anthropic_chat(&base_url, &name, effort)),
        catalog @ ("huggingface" | "perplexity") if explicit_primary.is_some()
            && explicit_fallback.is_none() && direct_responses_fenced => {
            // An inherited profile may either supply a real secondary or
            // leave this usage empty. Lock it even in the latter case.
            let secondary = query_scalar::<_, Option<i32>>(if lock {
                "SELECT text_low_llm_id FROM public.llm_profiles WHERE is_default_fallback AND id<>$1 FOR SHARE"
            } else {
                "SELECT text_low_llm_id FROM public.llm_profiles WHERE is_default_fallback AND id<>$1"
            }).bind(primary).fetch_optional(&mut **tx).await?.flatten().filter(|id| *id != from);
            if let Some(secondary) = secondary
                && query_scalar::<_, bool>(if lock {
                    "SELECT deleted_at IS NULL FROM public.llms WHERE id=$1 FOR SHARE"
                } else {
                    "SELECT deleted_at IS NULL FROM public.llms WHERE id=$1"
                }).bind(secondary).fetch_optional(&mut **tx).await? == Some(true)
            {
                return Ok(None);
            }
            if catalog == "huggingface" {
                (Transport::HuggingFace, qualified_voice_huggingface(&base_url, &name, effort))
            } else {
                (Transport::Perplexity, qualified_voice_perplexity(&base_url, &name, effort))
            }
        }
        _ => return Ok(None),
    };
    if chat.try_get::<bool, _>("is_active")? {
        // An active unsupported model or a missing credential is not proof
        // of provider inactivity and cannot route to a backup.
        if !qualified {
            return Ok(None);
        }
        let Some(encrypted_key) = chat.try_get("api_key")? else { return Ok(None) };
        let live = Model {
            id: from, code: chat.try_get("code")?, encrypted_key, name, base_url,
            input_image: chat.try_get("input_image")?, provider_id: chat.try_get("provider")?,
            closed_chat: None,
            provider_name: chat.try_get("name")?,
            rates: [
                chat.try_get("cost_per_input_token")?,
                chat.try_get("cost_per_cached_input_token")?,
                chat.try_get("cost_per_output_token")?,
            ],
        };
        return Ok(authorize(live, None, transport, &open_credential));
    }
    // Preserve the formerly supported inactive donor. Never submit that
    // historical alias itself or treat an unqualified active lane as absent.
    if !matches!(transport, Transport::DeepSeek) || (!qualified && name != "deepseek-chat") {
        return Ok(None);
    }
    let fallback = match explicit_fallback {
        Some(profile) => Some(profile),
        None => query_scalar::<_, i32>(if lock {
            "SELECT id FROM public.llm_profiles WHERE is_default_fallback FOR SHARE"
        } else {
            "SELECT id FROM public.llm_profiles WHERE is_default_fallback"
        }).fetch_optional(&mut **tx).await?,
    };
    let Some(profile) = fallback.filter(|profile| *profile != primary) else { return Ok(None) };
    let Some(backup) = model(tx, Some(profile), lock).await? else { return Ok(None) };
    if backup.id == from {
        return Ok(None);
    }
    Ok(authorize(backup, Some(Fallback { from, profile }), Transport::OpenAi, &open_credential))
}
