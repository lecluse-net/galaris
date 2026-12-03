//! Resolve a response-only Browser Voice turn before its first physical slot.
//! A live qualified DeepSeek Chat route owns its round's single submission.
//! Only a locally proved inactive DeepSeek Chat route may choose the
//! established plain OpenAI Responses lane. No provider error re-enters it.

use galaris_database::{Error, Postgres, Row, Transaction, query, query_scalar};
use reqwest::header::HeaderValue;

use super::{Model, model};
use crate::standalone_responses::qualified_voice_deepseek;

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
}

pub(super) enum Transport {
    OpenAi,
    DeepSeek,
}

impl Selected {
    pub fn model_id(&self) -> i32 {
        self.model.id
    }

    pub fn model_code(&self) -> &str {
        &self.model.code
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
    Some(Selected { model, credential, fallback, transport })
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
    let primary = match profiles.try_get::<Option<i32>, _>("profile_id")? {
        Some(profile) => Some(profile),
        None => query_scalar::<_, String>(if lock {
            "SELECT btrim(value) FROM public.params WHERE name=$1 AND value IS NOT NULL FOR SHARE"
        } else {
            "SELECT btrim(value) FROM public.params WHERE name=$1 AND value IS NOT NULL"
        }).bind(crate::dbadmin::CURRENT_PARAM).fetch_optional(&mut **tx).await?
            .and_then(|value| value.parse::<i32>().ok()),
    };
    let Some(primary) = primary else { return Ok(None) };
    // Keep the existing plain OpenAI lane for agents without an explicit
    // secondary. Do not silently remove an existing profile preference.
    if explicit_fallback.is_none()
        && let Some(live) = model(tx, Some(primary), lock).await?
    {
        return Ok(authorize(live, None, Transport::OpenAi, &open_credential));
    }

    let deepseek = query(&format!(
        "SELECT l.id,l.code,l.llm_name,l.input_image,l.cost_per_input_token,l.cost_per_cached_input_token,
                l.cost_per_output_token,p.id AS provider,p.name,p.base_url,p.api_key,p.is_active,
                f.text_low_reasoning_effort
           FROM public.llm_profiles f JOIN public.llms l ON l.id=f.text_low_llm_id
           JOIN public.llm_providers p ON p.id=l.llm_provider_id
          WHERE f.id=$1 AND l.deleted_at IS NULL AND l.resource_type='model'
            AND l.primary_capability='chat' AND NOT l.is_subscription AND l.input_text AND l.output_text
            AND l.llm_name IN ('deepseek-v4-pro','deepseek-chat') AND p.catalog_code='deepseek'
            AND p.provider_type='openai_compatible' AND p.deleted_at IS NULL
            AND p.user_id IS NULL AND p.oauth_credentials IS NULL AND p.configuration='{{}}'::jsonb {}",
        if lock { "FOR NO KEY UPDATE OF p FOR SHARE OF f,l" } else { "" },
    )).bind(primary).fetch_optional(&mut **tx).await?;
    let Some(deepseek) = deepseek else { return Ok(None) };
    let from: i32 = deepseek.try_get("id")?;
    let name: String = deepseek.try_get("llm_name")?;
    let base_url: String = deepseek.try_get("base_url")?;
    let qualified = qualified_voice_deepseek(&base_url, &name, deepseek.try_get("text_low_reasoning_effort")?);
    if deepseek.try_get::<bool, _>("is_active")? {
        // An active unsupported model or a missing credential is not proof
        // of provider inactivity and cannot route to a backup.
        if !qualified {
            return Ok(None);
        }
        let Some(encrypted_key) = deepseek.try_get("api_key")? else { return Ok(None) };
        let live = Model {
            id: from, code: deepseek.try_get("code")?, encrypted_key, name, base_url,
            input_image: deepseek.try_get("input_image")?, provider_id: deepseek.try_get("provider")?,
            provider_name: deepseek.try_get("name")?,
            rates: [
                deepseek.try_get("cost_per_input_token")?,
                deepseek.try_get("cost_per_cached_input_token")?,
                deepseek.try_get("cost_per_output_token")?,
            ],
        };
        return Ok(authorize(live, None, Transport::DeepSeek, &open_credential));
    }
    // Preserve the formerly supported inactive donor. Never submit that
    // historical alias itself or treat an unqualified active lane as absent.
    if !qualified && name != "deepseek-chat" {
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
