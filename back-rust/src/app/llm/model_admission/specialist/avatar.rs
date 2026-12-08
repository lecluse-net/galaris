//! Browser portrait generation uses the default profile, not the target's agent profile.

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
            && self.model.binding == current.model.binding
            && self.model.credential == current.model.credential
            && self.model_code == current.model_code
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
    let profile = sqlx::query_scalar::<_, Option<String>>(
        "SELECT value FROM public.params WHERE name='llm_profile_id' FOR SHARE",
    )
    .fetch_optional(&mut **tx)
    .await?
    .flatten()
    .and_then(|value| value.trim().parse::<i32>().ok())
    .filter(|id| *id > 0)
    .ok_or(MISSING)?;
    let llm_id = sqlx::query_scalar::<_, Option<i32>>(
        "SELECT image_llm_id FROM public.llm_profiles WHERE id=$1 FOR SHARE",
    )
    .bind(profile)
    .fetch_optional(&mut **tx)
    .await?
    .flatten()
    .ok_or(MISSING)?;
    let selected: Selected = sqlx::query_as(
        "SELECT m.id AS llm_id,m.llm_name AS model_name,m.code AS model_code,p.id AS provider_id,p.name AS provider_name,
         p.catalog_code,p.provider_type,p.base_url,p.api_key,NULLIF(p.oauth_credentials,'') IS NOT NULL AS has_oauth,
         p.user_id AS owner_id,p.subscription_acknowledged,m.is_subscription AS subscription,
         m.cost_per_input_token AS input_rate,m.cost_per_cached_input_token AS cached_input_rate,
         m.cost_per_output_token AS output_rate,
         COALESCE(p.max_concurrent_calls,CASE WHEN p.catalog_code IS NULL THEN 1 ELSE 10 END) AS provider_limit
         FROM public.llms m JOIN public.llm_providers p ON p.id=m.llm_provider_id
         WHERE m.id=$1 AND m.deleted_at IS NULL AND p.deleted_at IS NULL AND p.is_active
           AND m.input_text AND m.output_image
         FOR NO KEY UPDATE OF p,m",
    )
    .bind(llm_id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(MISSING)?;
    let model = selected.model;
    model
        .subscription_access(ModelAccess::Scoped(Some(requester)))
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
    Ok(AvatarModel {
        model: Model {
            binding,
            provider_name: model.provider_name,
            credential,
            provider_limit: selected.provider_limit,
        },
        requester,
        model_code: model.model_code,
        pricing: TokenPricing {
            input: model.input_rate,
            cached_input: model.cached_input_rate,
            output: model.output_rate,
        },
    })
}
