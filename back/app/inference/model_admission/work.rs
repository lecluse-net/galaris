//! Locked routing choices for native Work. Dispatch freezes identifiers only.
//! Admission still validates the chosen live provider and model.
use crate::app::inference::rig::ProviderProtocol as _;
use crate::app::inference::rig::ModelDriver;
use super::{RigDriver, RigProtocol, RigProviderSettings, TEXT_PROVIDER_JOIN};
use crate::app::inference::contracts::{InferenceError, InferenceRequest, ModelParameters, Output};
use serde_json::json;
use sqlx::{FromRow, PgConnection};
use uuid::Uuid;

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize, FromRow)]
pub(crate) struct DispatchTargets {
    pub(crate) profile: i32,
    pub(crate) decision: Option<i32>,
    pub(crate) low: Option<i32>,
    pub(crate) standard: Option<i32>,
    pub(crate) high: Option<i32>,
    pub(crate) high_effort: Option<String>,
}

pub(crate) async fn dispatch_targets(
    db: &mut PgConnection,
    profile: i32,
) -> Result<Option<DispatchTargets>, sqlx::Error> {
    sqlx::query_as(
        "SELECT id AS profile,decision_llm_id AS decision,text_low_llm_id AS low,
           text_standard_llm_id AS standard,
           (SELECT m.id FROM public.llms m WHERE m.id=p.text_high_llm_id AND m.deleted_at IS NULL
            FOR SHARE) AS high, text_high_reasoning_effort AS high_effort
         FROM public.llm_profiles p WHERE id=$1 FOR SHARE",
    )
    .bind(profile)
    .fetch_optional(db)
    .await
}

#[derive(FromRow)]
pub(crate) struct Model {
    pub(crate) id: i32,
    pub(crate) code: String,
    name: String,
    pub(crate) reasoning_effort: Option<String>,
    pub(crate) executor_high: bool,
    provider_type: String,
    catalog_code: Option<String>,
    base_url: String,
    has_key: bool,
    encrypted_key: bool,
}

impl Model {
    pub(crate) fn check_supported(&self, can_decrypt: bool) -> Result<RigProtocol, InferenceError> {
        if self.provider_type == crate::modules::SUBSCRIPTION.provider_type
            && self.catalog_code.as_deref() == Some(crate::modules::SUBSCRIPTION.code)
        {
            if !can_decrypt {
                return Err(InferenceError::Unavailable(
                    "The model provider credential is unavailable",
                ));
            }
            return Ok(RigProtocol::Codex {
                priority: self.name.ends_with(":fast"),
            });
        }
        let protocol =
            RigProtocol::for_provider(&self.provider_type, self.catalog_code.as_deref())?;
        // The worker verifies the real credential and endpoint before starting
        // a call. Admission only reads availability, never the secret itself.
        let allows_empty_key = protocol.allows_empty_key() || self.catalog_code.is_none();
        if (!self.has_key && !allows_empty_key) || (self.encrypted_key && !can_decrypt) {
            return Err(InferenceError::Unavailable(
                "The model provider credential is unavailable",
            ));
        }
        Ok(protocol)
    }

    pub(crate) fn check_turn(
        &self,
        protocol: RigProtocol,
        reasoning_effort: Option<&str>,
        output: Output,
        purpose: &str,
        temperature: f64,
    ) -> Result<(), InferenceError> {
        // Check the configured transport's encoding locally. The inference
        // worker loads the actual key before making a request.
        let settings = RigProviderSettings {
            protocol,
            base_url: self.base_url.clone(),
            api_key: if self.has_key {
                "catalog-validation".into()
            } else {
                String::new()
            },
            model: self.name.clone(),
        };
        RigDriver::validate_catalog_request(
            settings,
            &InferenceRequest {
                run_id: Uuid::new_v4(),
                llm_id: self.id,
                origin: Default::default(),
                prompt: "Return the Work result.".into(),
                system_prompt: String::new(),
                history: Vec::new(),
                parameters: ModelParameters {
                    temperature: Some(temperature),
                    additional: reasoning_effort
                        .into_iter()
                        .map(|value| ("reasoning_effort".into(), json!(value)))
                        .collect(),
                    ..Default::default()
                },
                output,
                purpose: purpose.into(),
                deadline_seconds: None,
            },
        )?;
        Ok(())
    }
}

const AVAILABLE_TEXT_MODEL: &str = "
           AND m.deleted_at IS NULL
           AND m.resource_type = 'model' AND m.input_text AND m.output_text
           AND (m.primary_capability = 'chat' OR m.service_capabilities ? 'chat')
           AND p.deleted_at IS NULL AND p.is_active AND (p.user_id IS NULL OR p.user_id = $2)
           AND CASE WHEN p.provider_type=$5 OR p.catalog_code=$4 THEN
                p.user_id=$2 AND p.subscription_acknowledged AND p.catalog_code=$4
                AND p.provider_type=$5 AND rtrim(p.base_url,'/')=$3
                AND NULLIF(p.oauth_credentials, '') IS NOT NULL
              ELSE NULLIF(p.oauth_credentials, '') IS NULL END";

/// A queued Deep turn retains its original model even if the profile changes.
pub(crate) async fn load_embedded_model(
    db: &mut PgConnection,
    id: i32,
    requester: i32,
) -> Result<Option<Model>, sqlx::Error> {
    static MODEL: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| format!(
        "SELECT m.id, m.code, m.llm_name AS name, NULL::text AS reasoning_effort,
                false AS executor_high, p.provider_type, p.catalog_code, p.base_url,
                NULLIF(p.api_key, '') IS NOT NULL AS has_key,
                COALESCE(left(p.api_key, 5) = 'gAAAA', false) AS encrypted_key
         FROM public.llms m {TEXT_PROVIDER_JOIN}
         WHERE m.id=$1 {AVAILABLE_TEXT_MODEL}
         FOR SHARE OF m, template, p"
    ));
    sqlx::query_as(MODEL.as_str())
        .bind(id)
        .bind(requester)
        .bind(crate::modules::SUBSCRIPTION.base_url)
        .bind(crate::modules::SUBSCRIPTION.code)
        .bind(crate::modules::SUBSCRIPTION.provider_type)
        .fetch_optional(db)
        .await
}

/// A denied high provider never causes a fallback to standard.
pub(crate) async fn load_model(
    db: &mut PgConnection,
    profile: i32,
    requester: i32,
    tier: &str,
) -> Result<Option<Model>, sqlx::Error> {
    if !matches!(tier, "dispatch" | "planner" | "executor_high" | "standard") {
        return Ok(None);
    }
    static MODEL: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
        format!(
        "SELECT m.id, m.code, m.llm_name AS name,
                CASE WHEN $6::text='dispatch' THEN profile.text_low_reasoning_effort
                    WHEN $6::text='planner' OR selected.executor_high THEN profile.text_high_reasoning_effort
                    ELSE profile.text_standard_reasoning_effort END AS reasoning_effort,
                selected.executor_high,
                p.provider_type, p.catalog_code, p.base_url, NULLIF(p.api_key, '') IS NOT NULL AS has_key,
                COALESCE(left(p.api_key, 5) = 'gAAAA', false) AS encrypted_key
         FROM public.llm_profiles profile
         CROSS JOIN LATERAL (
             SELECT $6::text='executor_high' AND EXISTS (
                 SELECT FROM public.llms configured
                 WHERE configured.id=profile.text_high_llm_id AND configured.deleted_at IS NULL
             ) AS executor_high
         ) selected
         JOIN public.llms m ON m.id = CASE WHEN $6::text='dispatch' THEN profile.text_low_llm_id
            WHEN $6::text='planner' OR selected.executor_high THEN profile.text_high_llm_id
            ELSE profile.text_standard_llm_id END
         {TEXT_PROVIDER_JOIN}
         WHERE profile.id = $1 AND ($6::text <> 'dispatch' OR profile.decision_llm_id IS NULL)
           {AVAILABLE_TEXT_MODEL}
         FOR SHARE OF profile, m, template, p"
    )
    });
    sqlx::query_as(MODEL.as_str())
        .bind(profile)
        .bind(requester)
        .bind(crate::modules::SUBSCRIPTION.base_url)
        .bind(crate::modules::SUBSCRIPTION.code)
        .bind(crate::modules::SUBSCRIPTION.provider_type)
        .bind(tier)
        .fetch_optional(db)
        .await
}
