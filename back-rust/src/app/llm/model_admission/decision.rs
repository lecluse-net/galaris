//! Named Decision profiles and the model bindings checked at physical admission.

use std::time::Duration;

use chrono::{DateTime, Utc};
use reqwest::header::HeaderValue;
use rig_reqwest::ReqwestClient;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool};

use crate::{
    app::agent::{
        contracts::InferenceError,
        decision::{DecisionQuestions, DecisionRequest, ProviderDecisionResponse},
    },
    bridge::openrouter::{self, DecisionError},
    core::params::crypto::Encryption,
};

use super::{
    AdmissionError, AdmittedModel, ConfiguredModel, ModelAccess, TokenPricing, budget,
    check_provider_capacity, provider_credential, storage_error,
};

#[cfg(test)]
mod tests;

/// A durable route issued from one named profile for the authenticated requester.
/// This snapshot contains only identifiers and fingerprints of non-secret settings.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DecisionProfileBinding {
    pub selector: String,
    pub profile_id: i32,
    pub reasoning_effort: Option<String>,
    requester: i32,
    profile_fingerprint: String,
    primary: ModelBinding,
    text_fallback: Option<ModelBinding>,
}

impl DecisionProfileBinding {
    pub(crate) fn primary_llm_id(&self) -> i32 {
        self.primary.llm_id
    }

    pub(crate) fn text_fallback_llm_id(&self) -> Option<i32> {
        self.text_fallback.as_ref().map(|model| model.llm_id)
    }

    pub(crate) fn has_text_fallback(&self) -> bool {
        self.text_fallback.is_some()
    }

    fn model(&self, leg: Leg) -> Result<&ModelBinding, InferenceError> {
        match leg {
            Leg::Primary => Ok(&self.primary),
            Leg::Text => self.text_fallback.as_ref().ok_or(InferenceError::Forbidden),
        }
    }

    async fn recheck_profile(
        &self,
        connection: &mut PgConnection,
        requester: i32,
        lock: bool,
    ) -> Result<(), InferenceError> {
        if self.requester != requester || requester < 1 {
            return Err(InferenceError::Forbidden);
        }
        let code = selector_profile(&self.selector)?;
        let profile = read_profile(connection, code, lock)
            .await
            .map_err(storage_error)?
            .ok_or(CHANGED_PROFILE)?;
        if profile.id != self.profile_id
            || profile.fingerprint() != self.profile_fingerprint
            || profile.effort() != self.reasoning_effort
            || profile.decision_llm_id != Some(self.primary.llm_id)
            || self
                .text_fallback_llm_id()
                .is_some_and(|id| profile.text_id() != Some(id))
        {
            return Err(CHANGED_PROFILE);
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct ModelBinding {
    llm_id: i32,
    fingerprint: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Leg {
    Primary,
    Text,
}

/// In-memory proof of the exact selected model and the credential version used
/// to initialize its transport. Credential fingerprints are never persisted.
pub(crate) struct DecisionPermit {
    profile_id: i32,
    profile_fingerprint: String,
    requester: i32,
    leg: Leg,
    binding: ModelBinding,
    provider_id: i32,
    provider_type: String,
    model_name: String,
    credential_revision: Option<[u8; 32]>,
}

impl DecisionPermit {
    pub(crate) fn llm_id(&self) -> i32 {
        self.binding.llm_id
    }

    pub(crate) fn provider_id(&self) -> i32 {
        self.provider_id
    }

    pub(crate) fn model_name(&self) -> &str {
        &self.model_name
    }

    pub(crate) fn is_text_fallback(&self) -> bool {
        self.leg == Leg::Text
    }
}

pub(crate) struct AdmittedDecisionModel {
    pub proof: DecisionPermit,
    pub provider_name: String,
    pub model_name: String,
    pub pricing: TokenPricing,
    transport: ReqwestClient,
    base_url: String,
    api_key: String,
}

impl AdmittedDecisionModel {
    pub(crate) async fn decide(
        &self,
        system_prompt: &str,
        prompt: &str,
        questions: &DecisionQuestions,
        timeout: Option<Duration>,
    ) -> Result<ProviderDecisionResponse, DecisionError> {
        openrouter::decide(
            &self.transport,
            &self.base_url,
            &self.api_key,
            DecisionRequest {
                model: self.proof.model_name(),
                system_prompt,
                prompt,
                questions,
                timeout,
            },
        )
        .await
    }
}

const CHANGED_PROFILE: InferenceError =
    InferenceError::Unavailable("The decision profile changed after admission");
const CHANGED_MODEL: InferenceError =
    InferenceError::Unavailable("The decision model binding changed after admission");

pub(crate) async fn resolve_decision_profile(
    pool: &PgPool,
    encryption: Option<&Encryption>,
    selector: &str,
    requester: i32,
    check_budget: bool,
) -> Result<DecisionProfileBinding, InferenceError> {
    let code = selector_profile(selector)?;
    let mut transaction = pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .await
        .map_err(storage_error)?;
    check_requester(&mut transaction, requester, check_budget).await?;
    let profile = read_profile(&mut transaction, code, false)
        .await
        .map_err(storage_error)?
        .ok_or(InferenceError::ModelNotFound)?;
    let primary_id = profile
        .decision_llm_id
        .ok_or(InferenceError::ModelNotFound)?;
    let primary = read_model(&mut transaction, primary_id, false)
        .await
        .map_err(storage_error)?
        .ok_or(InferenceError::ModelNotFound)?;
    primary.authorize(Leg::Primary, requester)?;
    primary.decision_credential(encryption)?;
    let text_fallback = if let Some(id) = profile.text_id() {
        read_model(&mut transaction, id, false)
            .await
            .map_err(storage_error)?
            .filter(|model| model.authorize(Leg::Text, requester).is_ok())
            .map(|model| model.binding())
    } else {
        None
    };
    transaction.commit().await.map_err(storage_error)?;
    Ok(DecisionProfileBinding {
        selector: selector.to_owned(),
        profile_id: profile.id,
        reasoning_effort: profile.effort(),
        requester,
        profile_fingerprint: profile.fingerprint(),
        primary: primary.binding(),
        text_fallback,
    })
}

pub(crate) async fn admit_decision_primary(
    pool: &PgPool,
    encryption: Option<&Encryption>,
    binding: &DecisionProfileBinding,
    requester: i32,
) -> Result<AdmittedDecisionModel, InferenceError> {
    let selected = read_bound_model(pool, binding, requester, Leg::Primary).await?;
    let proof = selected.permit(binding, Leg::Primary);
    let api_key = selected.decision_credential(encryption)?;
    Ok(AdmittedDecisionModel {
        proof,
        provider_name: selected.model.provider_name,
        model_name: selected.model.model_name,
        pricing: TokenPricing {
            input: selected.model.input_rate,
            cached_input: selected.model.cached_input_rate,
            output: selected.model.output_rate,
        },
        transport: super::super::rig::provider_transport()?,
        base_url: selected.model.base_url,
        api_key,
    })
}

pub(crate) async fn admit_decision_text(
    pool: &PgPool,
    encryption: Option<&Encryption>,
    binding: &DecisionProfileBinding,
    requester: i32,
) -> Result<(AdmittedModel, DecisionPermit), InferenceError> {
    let selected = read_bound_model(pool, binding, requester, Leg::Text).await?;
    let proof = selected.permit(binding, Leg::Text);
    Ok((selected.model.build(encryption, None)?, proof))
}

/// Recheck the frozen route and selected provider under the current journal
/// transaction. The caller also holds and rechecks the inference lease.
pub(crate) async fn lock_decision_admission(
    connection: &mut PgConnection,
    binding: &DecisionProfileBinding,
    proof: &DecisionPermit,
    requester: i32,
    priority: i32,
) -> Result<DateTime<Utc>, AdmissionError> {
    let expected = binding
        .model(proof.leg)
        .map_err(AdmissionError::Inference)?;
    if binding.requester != requester
        || proof.requester != requester
        || proof.profile_id != binding.profile_id
        || proof.profile_fingerprint != binding.profile_fingerprint
        || &proof.binding != expected
    {
        return Err(AdmissionError::Inference(InferenceError::Forbidden));
    }
    binding
        .recheck_profile(connection, requester, true)
        .await
        .map_err(AdmissionError::Inference)?;
    let selected = read_model(connection, expected.llm_id, true)
        .await?
        .ok_or(AdmissionError::Inference(CHANGED_MODEL))?;
    selected
        .authorize(proof.leg, requester)
        .map_err(AdmissionError::Inference)?;
    if selected.model.provider_id != proof.provider_id
        || selected.model.provider_type != proof.provider_type
        || selected.binding() != *expected
        || selected.credential_revision() != proof.credential_revision
    {
        return Err(AdmissionError::Inference(CHANGED_MODEL));
    }
    check_provider_capacity(
        connection,
        proof.provider_id,
        priority,
        selected.provider_limit,
    )
    .await?;
    budget::admit(connection, Some(requester), None).await
}

async fn read_bound_model(
    pool: &PgPool,
    binding: &DecisionProfileBinding,
    requester: i32,
    leg: Leg,
) -> Result<DecisionModelRow, InferenceError> {
    let expected = binding.model(leg)?;
    let mut transaction = pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .await
        .map_err(storage_error)?;
    binding
        .recheck_profile(&mut transaction, requester, false)
        .await?;
    check_requester(&mut transaction, requester, true).await?;
    let selected = read_model(&mut transaction, expected.llm_id, false)
        .await
        .map_err(storage_error)?
        .ok_or(CHANGED_MODEL)?;
    selected.authorize(leg, requester)?;
    if selected.binding() != *expected {
        return Err(CHANGED_MODEL);
    }
    transaction.commit().await.map_err(storage_error)?;
    Ok(selected)
}

async fn check_requester(
    connection: &mut PgConnection,
    requester: i32,
    check_budget: bool,
) -> Result<(), InferenceError> {
    budget::assert_active_user(connection, requester)
        .await
        .map_err(AdmissionError::inference_error)?;
    if check_budget {
        budget::check(connection, requester)
            .await
            .map_err(AdmissionError::inference_error)?;
    }
    Ok(())
}

fn selector_profile(selector: &str) -> Result<&str, InferenceError> {
    selector
        .strip_suffix("/decision/default")
        .filter(|code| !code.is_empty() && code.chars().count() <= 100 && !code.contains('/'))
        .ok_or(InferenceError::InvalidRequest(
            "Invalid decision profile selector",
        ))
}

#[derive(sqlx::FromRow)]
struct ProfileRow {
    id: i32,
    code: String,
    decision_llm_id: Option<i32>,
    text_standard_llm_id: Option<i32>,
    text_standard_reasoning_effort: Option<String>,
    decision_fallback_policy: String,
}

impl ProfileRow {
    fn text_id(&self) -> Option<i32> {
        self.text_standard_llm_id
            .filter(|_| self.decision_fallback_policy == "text_on_failure")
    }

    fn effort(&self) -> Option<String> {
        let value = self
            .text_standard_reasoning_effort
            .as_deref()?
            .trim()
            .to_ascii_lowercase();
        match value.as_str() {
            "minimal" => Some("low".to_owned()),
            "none" | "low" | "medium" | "high" | "xhigh" | "max" => Some(value),
            _ => None,
        }
    }

    fn fingerprint(&self) -> String {
        fingerprint(json!({
            "code": self.code, "decision": self.decision_llm_id, "text": self.text_id(),
            "fallback": self.decision_fallback_policy, "effort": self.effort(),
        }))
    }
}

async fn read_profile(
    connection: &mut PgConnection,
    code: &str,
    lock: bool,
) -> Result<Option<ProfileRow>, sqlx::Error> {
    let suffix = if lock { " FOR SHARE" } else { "" };
    let query = format!("SELECT id, code, decision_llm_id, text_standard_llm_id,
        text_standard_reasoning_effort, decision_fallback_policy FROM llm_profiles WHERE code=$1{suffix}");
    sqlx::query_as(&query)
        .bind(code)
        .fetch_optional(connection)
        .await
}

#[derive(sqlx::FromRow)]
struct DecisionModelRow {
    #[sqlx(flatten)]
    model: ConfiguredModel,
    configuration: Value,
    capabilities: Value,
    input_text: bool,
    output_text: bool,
    provider_limit: i32,
}

impl DecisionModelRow {
    fn authorize(&self, leg: Leg, requester: i32) -> Result<(), InferenceError> {
        self.model
            .subscription_access(ModelAccess::Scoped(Some(requester)))?;
        let capability = match leg {
            Leg::Primary => "decision",
            Leg::Text => "chat",
        };
        if !self
            .capabilities
            .as_array()
            .is_some_and(|all| all.iter().any(|entry| entry == capability))
        {
            return Err(InferenceError::ModelNotFound);
        }
        match leg {
            Leg::Primary
                if self.model.catalog_code.as_deref() != Some("openrouter")
                    || self.model.provider_type != "openai_compatible" =>
            {
                Err(InferenceError::Unavailable(
                    "The selected provider has no Decision adapter",
                ))
            }
            Leg::Text if !self.input_text || !self.output_text => {
                Err(InferenceError::ModelNotFound)
            }
            _ => Ok(()),
        }
    }

    fn decision_credential(
        &self,
        encryption: Option<&Encryption>,
    ) -> Result<String, InferenceError> {
        openrouter::decision_endpoint(&self.model.base_url)
            .map_err(|_| InferenceError::Unavailable("Invalid decision provider endpoint"))?;
        let key = provider_credential(self.model.api_key.as_deref(), encryption)?;
        if key.trim().is_empty() || HeaderValue::from_str(&key).is_err() {
            return Err(InferenceError::Unavailable(
                "Invalid decision provider credential",
            ));
        }
        Ok(key)
    }

    fn binding(&self) -> ModelBinding {
        ModelBinding {
            llm_id: self.model.llm_id,
            // Same identity inputs as Python decision_binding.model_binding.
            fingerprint: fingerprint(json!({
                "model": self.model.model_name, "provider": self.model.provider_id,
                "endpoint": self.model.base_url, "catalog_code": self.model.catalog_code,
                "configuration": self.configuration, "capabilities": self.capabilities,
            })),
        }
    }

    fn credential_revision(&self) -> Option<[u8; 32]> {
        self.model
            .api_key
            .as_deref()
            .map(|stored| Sha256::digest(stored.as_bytes()).into())
    }

    fn permit(&self, binding: &DecisionProfileBinding, leg: Leg) -> DecisionPermit {
        DecisionPermit {
            profile_id: binding.profile_id,
            profile_fingerprint: binding.profile_fingerprint.clone(),
            requester: binding.requester,
            leg,
            binding: self.binding(),
            provider_id: self.model.provider_id,
            provider_type: self.model.provider_type.clone(),
            model_name: self.model.model_name.clone(),
            credential_revision: self.credential_revision(),
        }
    }
}

async fn read_model(
    connection: &mut PgConnection,
    llm_id: i32,
    lock: bool,
) -> Result<Option<DecisionModelRow>, sqlx::Error> {
    let suffix = if lock {
        " FOR NO KEY UPDATE OF p, m"
    } else {
        ""
    };
    let query = format!(
        "SELECT m.id AS llm_id, m.llm_name AS model_name, m.code AS model_code,
            p.id AS provider_id, p.name AS provider_name, p.catalog_code, p.provider_type,
            p.base_url, p.api_key, NULLIF(p.oauth_credentials, '') IS NOT NULL AS has_oauth,
            p.user_id AS owner_id, p.subscription_acknowledged, m.is_subscription AS subscription,
            m.cost_per_input_token AS input_rate, m.cost_per_cached_input_token AS cached_input_rate,
            m.cost_per_output_token AS output_rate, p.configuration,
            m.service_capabilities AS capabilities, m.input_text, m.output_text,
            coalesce(p.max_concurrent_calls, CASE WHEN p.provider_type='ollama' OR p.catalog_code IS NULL
                 THEN 1 ELSE 10 END) AS provider_limit
         FROM llms m JOIN llm_providers p ON p.id=m.llm_provider_id
         WHERE m.id=$1 AND m.deleted_at IS NULL AND p.deleted_at IS NULL AND p.is_active
               AND m.resource_type='model'{suffix}",
    );
    sqlx::query_as(&query)
        .bind(llm_id)
        .fetch_optional(connection)
        .await
}

fn fingerprint(mut value: Value) -> String {
    value.sort_all_objects();
    format!("{:x}", Sha256::digest(value.to_string().as_bytes()))
}
