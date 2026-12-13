use chrono::{DateTime, Utc};
use sqlx::{Postgres, Transaction};

use super::{
    AdmissionError, ConfiguredModel, ModelAccess, TokenPricing, direct::PendingDirect,
    provider_credential,
};
use crate::{
    app::{harness::contracts::InferenceError, llm::embedding::EmbeddingDriver},
    bridge::perplexity,
    core::params::crypto::Encryption,
};

pub(in crate::app::llm) const PRIORITY: i32 = 2;

pub(in crate::app::llm) struct AdmittedEmbedding {
    pub ticket: super::super::worker::arbitration::Ticket,
    requester: i32,
    pub driver: EmbeddingDriver,
    pub started_at: DateTime<Utc>,
    pub llm_id: i32,
    pub provider_id: i32,
    pub provider_name: String,
    pub provider_code: Option<String>,
    pub model: String,
    pub pricing: TokenPricing,
}

impl AdmittedEmbedding {
    pub fn requester(&self) -> i32 {
        self.requester
    }
}

#[derive(sqlx::FromRow)]
struct ProfileModel {
    #[sqlx(flatten)]
    model: ConfiguredModel,
    provider_limit: i32,
}

/// Keep the profile, model and provider rows locked until the call permit
/// is inserted in the caller's transaction.
pub(in crate::app::llm) async fn admit_embedding_in(
    transaction: &mut Transaction<'_, Postgres>,
    requester: i32,
    selector: &str,
    encryption: Option<&Encryption>,
    dimensions: Option<usize>,
    pending: &mut Option<PendingDirect>,
) -> Result<AdmittedEmbedding, AdmissionError> {
    let profile = selector
        .strip_suffix("/embedding/default")
        .filter(|code| !code.is_empty() && !code.contains('/'))
        .ok_or(AdmissionError::Inference(InferenceError::InvalidRequest(
            "Invalid embedding profile selector.",
        )))?;
    let selected: ProfileModel = sqlx::query_as(
        "SELECT m.id AS llm_id, m.llm_name AS model_name, m.code AS model_code,
                p.id AS provider_id, p.name AS provider_name, p.catalog_code, p.provider_type,
                p.base_url, p.api_key, NULLIF(p.oauth_credentials, '') IS NOT NULL AS has_oauth,
                p.user_id AS owner_id, p.subscription_acknowledged, m.is_subscription AS subscription,
                m.cost_per_input_token AS input_rate, m.cost_per_cached_input_token AS cached_input_rate,
                m.cost_per_output_token AS output_rate,
                coalesce(p.max_concurrent_calls, CASE WHEN p.provider_type='ollama' OR p.catalog_code IS NULL
                    THEN 1 ELSE 10 END) AS provider_limit
         FROM llm_profiles profile JOIN llms m ON m.id=profile.vector_llm_id
           JOIN llm_providers p ON p.id=m.llm_provider_id
         WHERE profile.code=$1 AND m.resource_type='model'
           AND m.deleted_at IS NULL AND p.deleted_at IS NULL AND p.is_active
           AND (m.primary_capability='embedding' OR m.service_capabilities ? 'embedding')
         FOR SHARE OF profile FOR NO KEY UPDATE OF p, m",
    )
    .bind(profile)
    .fetch_optional(&mut **transaction)
    .await?
    .ok_or(AdmissionError::Inference(InferenceError::ModelNotFound))?;
    let model = selected.model;
    if model.signed_code().is_some() {
        return Err(AdmissionError::Inference(InferenceError::Unavailable(
            "The selected provider has no embedding adapter.",
        )));
    }
    model
        .subscription_access(ModelAccess::Scoped(Some(requester)))
        .map_err(AdmissionError::Inference)?;
    let ollama = model.provider_type == "ollama" || model.catalog_code.as_deref() == Some("ollama");
    let huggingface = model.catalog_code.as_deref() == Some("huggingface")
        || model.catalog_code.is_none()
            && url::Url::parse(&model.base_url).is_ok_and(|url| {
                url.scheme() == "https"
                    && url.host_str() == Some("router.huggingface.co")
                    && url.path().trim_end_matches('/') == "/v1"
            });
    if !huggingface && !ollama && model.provider_type != "openai_compatible" {
        return Err(AdmissionError::Inference(InferenceError::Unavailable(
            "The selected provider has no embedding adapter.",
        )));
    }
    let api_key = provider_credential(model.api_key.as_deref(), encryption)
        .map_err(AdmissionError::Inference)?;
    let driver = if huggingface {
        EmbeddingDriver::huggingface(model.model_name.clone(), &api_key, dimensions)
    } else {
        let versioned = (model.catalog_code.as_deref() == Some("perplexity"))
            .then(|| perplexity::configured_base_url(&model.base_url));
        EmbeddingDriver::new(
            versioned.as_deref().unwrap_or(&model.base_url),
            model.model_name.clone(),
            api_key,
            ollama,
            dimensions,
        )
    }
    .map_err(AdmissionError::Inference)?;
    let (ticket, started_at) = PendingDirect::admit(
        pending,
        transaction,
        requester,
        &model,
        serde_json::json!([selector, dimensions]),
        PRIORITY,
        selected.provider_limit,
    )
    .await?;
    Ok(AdmittedEmbedding {
        ticket,
        requester,
        driver,
        started_at,
        llm_id: model.llm_id,
        provider_id: model.provider_id,
        provider_name: model.provider_name,
        provider_code: model.catalog_code,
        model: model.model_name,
        pricing: TokenPricing {
            input: model.input_rate,
            cached_input: None,
            output: model.output_rate,
        },
    })
}
