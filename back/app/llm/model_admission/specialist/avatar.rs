//! Browser portraits use the default profile. A delegated portrait uses
//! exactly one effective profile belonging to the caller.

use super::{Binding, MISSING, Model, Selected, reserve_in};
use crate::app::llm::model_admission::{
    AdmissionError, ModelAccess, TokenPricing, provider_credential,
};
use crate::core::params::crypto::Encryption;
use chrono::{DateTime, Utc};
use sqlx::{Postgres, Transaction};

pub(crate) struct AvatarModel {
    model: Model,
    requester: i32,
    delegated_agent: Option<i32>,
    profile: i32,
    provider_owner: Option<i32>,
    pub(crate) model_code: String,
    pub(crate) pricing: TokenPricing,
}

impl AvatarModel {
    pub(crate) fn binding(&self) -> &Binding {
        &self.model.binding
    }

    pub(crate) fn credential(&self) -> &str {
        &self.model.credential
    }

    pub(crate) fn matches(&self, current: &Self) -> bool {
        self.requester == current.requester
            && self.delegated_agent == current.delegated_agent
            && self.profile == current.profile
            && self.provider_owner == current.provider_owner
            && self.rates() == current.rates()
            && self.model.binding == current.model.binding
            && self.model.credential == current.model.credential
            && self.model_code == current.model_code
    }

    fn rates(&self) -> [Option<u64>; 3] {
        [
            self.pricing.input,
            self.pricing.cached_input,
            self.pricing.output,
        ]
        .map(|v| v.map(f64::to_bits))
    }

    pub(in crate::app::llm) fn delegated_agent(&self) -> Option<i32> {
        self.delegated_agent
    }

    /// Only the keyed tag can leave model admission. The endpoint and
    /// credential are never present in the approval payload.
    pub(crate) fn approval_tag(&self, key: &Encryption) -> String {
        let canonical = serde_json::json!([
            self.delegated_agent,
            self.requester,
            self.profile,
            self.provider_owner,
            // Keep the historical v1 slot. This used to be false for every permitted approval.
            false,
            self.binding(),
            self.model_code,
            self.rates(),
            self.credential()
        ])
        .to_string();
        hex::encode(key.authenticate(b"galaris.agent-avatar-model/v1\0", canonical.as_bytes()))
    }

    pub(in crate::app::llm) fn provider_name(&self) -> &str {
        &self.model.provider_name
    }

    pub(in crate::app::llm) fn requester(&self) -> i32 {
        self.requester
    }

    pub(in crate::app::llm) async fn reserve(
        &self,
        tx: &mut Transaction<'_, Postgres>,
    ) -> Result<DateTime<Utc>, AdmissionError> {
        reserve_in(tx, Some(self.requester), &self.model).await
    }
}

pub(crate) async fn select_default_in(
    tx: &mut Transaction<'_, Postgres>,
    encryption: Option<&Encryption>,
    requester: i32,
) -> Result<AvatarModel, AdmissionError> {
    select_in(tx, encryption, requester, None, None, Selection::Execution).await
}

pub(crate) async fn select_delegated_in(
    tx: &mut Transaction<'_, Postgres>,
    key: &Encryption,
    agent: i32,
) -> Result<AvatarModel, AdmissionError> {
    delegated(tx, key, agent, Selection::Execution).await
}

enum Selection {
    Catalogue,
    Execution,
}

/// Only the provider code may leave this non-reserving lookup. A catalogue
/// recheck can run while holding the user's budget lock. Taking a provider
/// reservation here would invert the order of every real image admission.
pub(crate) async fn catalogue_provider(
    tx: &mut Transaction<'_, Postgres>,
    key: &Encryption,
    agent: i32,
) -> Result<String, AdmissionError> {
    let selected = delegated(tx, key, agent, Selection::Catalogue).await?;
    Ok(selected.model.binding.provider_code)
}

async fn delegated(
    tx: &mut Transaction<'_, Postgres>,
    key: &Encryption,
    agent: i32,
    selection: Selection,
) -> Result<AvatarModel, AdmissionError> {
    let (owner, profile) = crate::app::agent::lock_active_profile(tx, agent)
        .await?
        .ok_or(AdmissionError::Inference(
        crate::app::harness::contracts::InferenceError::Forbidden,
    ))?;
    select_in(tx, Some(key), owner, Some(agent), profile, selection).await
}

async fn select_in(
    tx: &mut Transaction<'_, Postgres>,
    encryption: Option<&Encryption>,
    requester: i32,
    delegated_agent: Option<i32>,
    profile: Option<i32>,
    selection: Selection,
) -> Result<AvatarModel, AdmissionError> {
    let profile = match profile {
        Some(id) => id,
        None => crate::app::llm::profile_selection::lock_current_profile_id(tx)
            .await?
            .filter(|id| *id > 0)
            .ok_or(MISSING)?,
    };
    let llm_id = sqlx::query_scalar::<_, Option<i32>>(
        "SELECT image_llm_id FROM public.llm_profiles WHERE id=$1 FOR SHARE",
    )
    .bind(profile)
    .fetch_optional(&mut **tx)
    .await?
    .flatten()
    .ok_or(MISSING)?;
    let lock = match selection {
        Selection::Catalogue => "",
        Selection::Execution => " FOR NO KEY UPDATE OF p,m",
    };
    let selected: Selected = sqlx::query_as(&format!(
        "SELECT m.id AS llm_id,m.llm_name AS model_name,m.code AS model_code,p.id AS provider_id,p.name AS provider_name,
         p.catalog_code,p.provider_type,p.base_url,p.api_key,NULLIF(p.oauth_credentials,'') IS NOT NULL AS has_oauth,
         p.user_id AS owner_id,p.subscription_acknowledged,m.is_subscription AS subscription,
         m.cost_per_input_token AS input_rate,m.cost_per_cached_input_token AS cached_input_rate,
         m.cost_per_output_token AS output_rate,
         jsonb_build_array(m.cost_per_input_token,m.cost_per_cached_input_token,m.cost_per_output_token) AS pricing_snapshot,
         COALESCE(p.max_concurrent_calls,CASE WHEN p.catalog_code IS NULL THEN 1 ELSE 10 END) AS provider_limit
         FROM public.llms m JOIN public.llm_providers p ON p.id=m.llm_provider_id
         WHERE m.id=$1 AND m.deleted_at IS NULL AND p.deleted_at IS NULL AND p.is_active
           AND m.input_text AND m.output_image{lock}"
    ))
    .bind(llm_id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(MISSING)?;
    let model = selected.model;
    model
        .credential_access(ModelAccess::Scoped(Some(requester)))
        .map_err(AdmissionError::Inference)?;
    crate::app::llm::provider_resources::safe_endpoint(&model.base_url).map_err(|_| MISSING)?;
    let credential = provider_credential(model.api_key.as_deref(), encryption)
        .map_err(AdmissionError::Inference)?;
    if credential.trim().is_empty() {
        return Err(MISSING);
    }
    let binding = Binding {
        llm_id,
        provider_id: model.provider_id,
        provider_code: model.catalog_code.unwrap_or(model.provider_type),
        provider_base_url: model.base_url,
        model: model.model_name,
    };
    let pricing = model.pricing;
    Ok(AvatarModel {
        model: Model {
            specialty: super::Specialty::ImageGenerate,
            pricing_snapshot: selected.pricing_snapshot,
            pricing,
            binding,
            provider_name: model.provider_name,
            credential,
            provider_limit: selected.provider_limit,
        },
        requester,
        delegated_agent,
        profile,
        provider_owner: model.owner_id,
        model_code: model.model_code,
        pricing,
    })
}
