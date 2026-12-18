//! Freeze the driver for the current phase, execution model and limits.

use serde_json::json;
use sqlx::{FromRow, Postgres, Transaction};
use uuid::Uuid;

use super::super::native_plan::{MAX_PLAN_LEAVES, planning_output};
use super::{LaunchError, WorkDriver};
use crate::{
    app::{
        dispatch::{
            DispatchSelection, DriverPolicy, Effort, WorkConstraints, plan::PlanLimits,
            work_dispatch,
        },
        harness::contracts::{InferenceError, InferenceRequest, ModelParameters, Output},
        harnesses::configuration::{self, ExecutionPolicy, ReadError},
        llm::{
            model_admission::decision::{
                DecisionProfileBinding, resolve_work_dispatch_decision_in,
            },
            rig::{RigDriver, RigProtocol, RigProviderSettings},
        },
    },
    core::params::crypto::Encryption,
};

pub(in crate::app::work) struct Target {
    pub driver: WorkDriver,
    pub model_id: i32,
    pub model_code: String,
    pub executor_profile_effort: Effort,
    pub reasoning_effort: Option<String>,
    pub system_prompt: String,
    pub request_limit: u32,
    pub parallel_work_items: Option<i64>,
    pub deadline_seconds: Option<f64>,
}

pub(in crate::app::work) struct DispatchModel {
    pub model_id: i32,
    pub model_code: String,
    pub reasoning_effort: Option<String>,
    pub decision: Option<DecisionProfileBinding>,
}

/// Freeze routing inputs, never provider credentials. This is separate from
/// live model admission, which still checks access to the selected successor.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize, FromRow)]
pub(super) struct DispatchTargets {
    profile: i32,
    decision: Option<i32>,
    low: Option<i32>,
    standard: Option<i32>,
    high: Option<i32>,
    high_effort: Option<String>,
}

pub(super) async fn dispatch_targets(
    tx: &mut Transaction<'_, Postgres>,
    agent_id: i32,
) -> Result<DispatchTargets, LaunchError> {
    let agent = load_agent_for(false, tx, agent_id).await?;
    if agent.agent_driver != "internal" {
        return Err(LaunchError::Unsupported);
    }
    let profile = effective_profile_id(tx, agent.profile_id).await?;
    sqlx::query_as(
        "SELECT id AS profile,decision_llm_id AS decision,text_low_llm_id AS low,
           text_standard_llm_id AS standard,
           (SELECT m.id FROM public.llms m WHERE m.id=p.text_high_llm_id AND m.deleted_at IS NULL
            FOR SHARE) AS high, text_high_reasoning_effort AS high_effort
         FROM public.llm_profiles p WHERE id=$1 FOR SHARE",
    )
    .bind(profile)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(LaunchError::Unsupported)
}

pub(in crate::app::work) struct PlannerTarget {
    pub model_id: i32,
    pub model_code: String,
    pub reasoning_effort: Option<String>,
    pub limits: PlanLimits,
    pub parallel_work_items: Option<i64>,
    pub deadline_seconds: Option<f64>,
}

pub(in crate::app::work) struct SynthesisTarget {
    pub model_id: i32,
    pub model_code: String,
    pub reasoning_effort: Option<String>,
    pub parallel_work_items: Option<i64>,
    pub deadline_seconds: Option<f64>,
}

#[derive(FromRow)]
pub(super) struct AgentProfile {
    agent_driver: String,
    profile_id: Option<i32>,
    first_name: String,
    last_name: String,
    job_title: Option<String>,
    personality: Option<String>,
    job_description: Option<String>,
}

#[derive(FromRow)]
struct Model {
    id: i32,
    code: String,
    name: String,
    reasoning_effort: Option<String>,
    executor_high: bool,
    provider_type: String,
    catalog_code: Option<String>,
    base_url: String,
    has_key: bool,
    encrypted_key: bool,
}

#[derive(Clone, Copy)]
enum Tier {
    Standard,
    ExecutorHigh,
    Dispatch,
    Planner,
}

impl Tier {
    fn code(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::ExecutorHigh => "executor_high",
            Self::Dispatch => "dispatch",
            Self::Planner => "planner",
        }
    }
}

pub(in crate::app::work) async fn resolve(
    tx: &mut Transaction<'_, Postgres>,
    agent_id: i32,
    requester: i32,
    reasoning_override: Option<&str>,
    encryption: Option<&Encryption>,
) -> Result<Target, LaunchError> {
    resolve_execution(
        tx,
        agent_id,
        requester,
        Effort::Standard,
        reasoning_override,
        encryption,
    )
    .await
}

pub(in crate::app::work) async fn resolve_execution(
    tx: &mut Transaction<'_, Postgres>,
    agent_id: i32,
    requester: i32,
    requested: Effort,
    reasoning_override: Option<&str>,
    encryption: Option<&Encryption>,
) -> Result<Target, LaunchError> {
    resolve_target(tx, agent_id, requester, requested, reasoning_override, encryption, WorkDriver::Internal).await
}

pub(in crate::app::work) async fn resolve_target(
    tx: &mut Transaction<'_, Postgres>,
    agent_id: i32,
    requester: i32,
    requested: Effort,
    reasoning_override: Option<&str>,
    encryption: Option<&Encryption>,
    driver: WorkDriver,
) -> Result<Target, LaunchError> {
    let agent = load_agent_for(false, tx, agent_id).await?;
    if agent.agent_driver != "internal" {
        return Err(LaunchError::Unsupported);
    }
    let default_parallelism = match driver {
        WorkDriver::Internal => None,
        WorkDriver::ClaudeEmbedded if encryption.is_some() => Some(1_i64),
        WorkDriver::ClaudeEmbedded => return Err(LaunchError::Unsupported),
    };
    let policy = load_policy(tx, driver.code()).await?;
    let tier = match requested {
        Effort::Standard => Tier::Standard,
        Effort::High => Tier::ExecutorHigh,
    };
    let model = load_model(tx, agent.profile_id, requester, tier).await?;
    let protocol = model.check_supported(driver, encryption.is_some())?;
    let reasoning_effort = model.resolve_effort(reasoning_override)?;
    if requested == Effort::High && driver == WorkDriver::Internal {
        model.check_turn(
            protocol,
            reasoning_effort.as_deref(),
            Output::Text,
            "agent.exec",
            0.0,
        )?;
    }
    let request_limit = parameter(tx, "WORK_AGENT_MAX_REQUESTS")
        .await?
        .and_then(|value| value.trim().parse::<u32>().ok())
        .filter(|value| (1..=500).contains(value))
        .unwrap_or(200);
    let parallel_work_items = match (default_parallelism, policy.max_parallel_work_items) {
        (Some(default), Some(configured)) => Some(default.min(configured)),
        (default, configured) => default.or(configured),
    };
    Ok(Target {
        driver,
        model_id: model.id,
        model_code: model.code,
        executor_profile_effort: if model.executor_high {
            Effort::High
        } else {
            Effort::Standard
        },
        reasoning_effort,
        system_prompt: agent.system_prompt(),
        parallel_work_items,
        request_limit,
        deadline_seconds: policy.execution_timeout_seconds,
    })
}

pub(in crate::app::work) async fn resolve_dispatch(
    tx: &mut Transaction<'_, Postgres>,
    agent_id: i32,
    requester: i32,
    encryption: Option<&Encryption>,
) -> Result<Option<DispatchModel>, LaunchError> {
    let agent = load_agent_for(false, tx, agent_id).await?;
    if agent.agent_driver != "internal" {
        return Err(LaunchError::Unsupported);
    }
    let profile = effective_profile_id(tx, agent.profile_id).await?;
    if let Some((binding, model_code)) =
        resolve_work_dispatch_decision_in(tx, encryption, profile, requester).await?
    {
        return Ok(Some(DispatchModel {
            model_id: binding.primary_llm_id(),
            model_code,
            reasoning_effort: binding.reasoning_effort.clone(),
            decision: Some(binding),
        }));
    }
    // Missing configuration is the only case where a text-only direct answer
    // may replace dispatch. A configured but unavailable model is an error.
    if sqlx::query_scalar::<_, bool>(
        "SELECT decision_llm_id IS NULL AND text_low_llm_id IS NULL
         FROM public.llm_profiles WHERE id=$1 FOR SHARE",
    )
    .bind(profile)
    .fetch_one(&mut **tx)
    .await?
    {
        return Ok(None);
    }
    let model = load_model(tx, Some(profile), requester, Tier::Dispatch).await?;
    let protocol = model.check_supported(WorkDriver::Internal, encryption.is_some())?;
    let reasoning_effort = model.resolve_effort(None)?;
    let policy =
        DriverPolicy::for_driver(Some("internal")).map_err(|_| LaunchError::Unsupported)?;
    let DispatchSelection::Infer(choices) =
        work_dispatch(policy, WorkConstraints::default()).map_err(|_| LaunchError::Unsupported)?
    else {
        return Err(LaunchError::Unsupported);
    };
    model.check_turn(
        protocol,
        reasoning_effort.as_deref(),
        choices.output()?,
        "agent.dispatch",
        0.0,
    )?;
    Ok(Some(DispatchModel {
        model_id: model.id,
        model_code: model.code,
        reasoning_effort,
        decision: None,
    }))
}

pub(in crate::app::work) async fn resolve_planner(
    tx: &mut Transaction<'_, Postgres>,
    agent_id: i32,
    requester: i32,
    reasoning_override: Option<&str>,
    encryption: Option<&Encryption>,
) -> Result<PlannerTarget, LaunchError> {
    let (model, policy) = load_internal_high(tx, agent_id, requester).await?;
    let protocol = model.check_supported(WorkDriver::Internal, encryption.is_some())?;
    let reasoning_effort = model.resolve_effort(reasoning_override)?;
    model.check_turn(
        protocol,
        reasoning_effort.as_deref(),
        planning_output(),
        "agent.planning",
        0.0,
    )?;
    Ok(PlannerTarget {
        model_id: model.id,
        model_code: model.code,
        reasoning_effort,
        limits: PlanLimits {
            max_depth: bounded_plan_limit(tx, "WORK_PLAN_MAX_DEPTH", 3, 10).await?,
            max_leaves: bounded_plan_limit(tx, "WORK_PLAN_MAX_LEAVES", 200, MAX_PLAN_LEAVES)
                .await?,
            parent_depth: 0,
        },
        parallel_work_items: policy.max_parallel_work_items,
        deadline_seconds: policy.execution_timeout_seconds,
    })
}

pub(in crate::app::work) async fn resolve_synthesis(
    tx: &mut Transaction<'_, Postgres>,
    agent_id: i32,
    requester: i32,
    reasoning_override: Option<&str>,
    encryption: Option<&Encryption>,
) -> Result<SynthesisTarget, LaunchError> {
    let (model, policy) = load_internal_high(tx, agent_id, requester).await?;
    let protocol = model.check_supported(WorkDriver::Internal, encryption.is_some())?;
    let reasoning_effort = model.resolve_effort(reasoning_override)?;
    model.check_turn(
        protocol,
        reasoning_effort.as_deref(),
        Output::Text,
        "agent.synthesis",
        0.2,
    )?;
    Ok(SynthesisTarget {
        model_id: model.id,
        model_code: model.code,
        reasoning_effort,
        parallel_work_items: policy.max_parallel_work_items,
        deadline_seconds: policy.execution_timeout_seconds,
    })
}

async fn load_internal_high(
    tx: &mut Transaction<'_, Postgres>,
    agent_id: i32,
    requester: i32,
) -> Result<(Model, ExecutionPolicy), LaunchError> {
    let agent = load_agent_for(false, tx, agent_id).await?;
    if agent.agent_driver != "internal" {
        return Err(LaunchError::Unsupported);
    }
    let policy = load_policy(tx, &agent.agent_driver).await?;
    let model = load_model(tx, agent.profile_id, requester, Tier::Planner).await?;
    Ok((model, policy))
}

pub(super) async fn load_agent_for(
    external: bool,
    tx: &mut Transaction<'_, Postgres>,
    agent_id: i32,
) -> Result<AgentProfile, LaunchError> {
    // Both historical embedded codes use the same phase-based routing.
    // External assignments retain their independent lifecycle.
    sqlx::query_as(
        "SELECT CASE WHEN agent_driver='claude_embedded' THEN 'internal' ELSE agent_driver END AS agent_driver,
                profile_id, first_name, last_name, job_title,
                left(personality, 4096) AS personality, left(job_description, 4096) AS job_description
         FROM public.agents a
         WHERE a.id = $1 AND a.deleted_at IS NULL AND ($2 OR (a.work_harness_id IS NULL
           AND NOT EXISTS (SELECT FROM public.agent_harnesses h WHERE h.agent_id = a.id)))
         FOR SHARE OF a",
    )
    .bind(agent_id)
    .bind(external)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(LaunchError::Unsupported)
}

async fn effective_profile_id(
    tx: &mut Transaction<'_, Postgres>,
    agent_profile: Option<i32>,
) -> Result<i32, LaunchError> {
    match agent_profile {
        Some(profile_id) => Some(profile_id),
        None => parameter(tx, "llm_profile_id")
            .await?
            .and_then(|value| value.trim().parse::<i32>().ok()),
    }
    .ok_or(LaunchError::Inference(InferenceError::ModelNotFound))
}

async fn load_model(
    tx: &mut Transaction<'_, Postgres>,
    agent_profile: Option<i32>,
    requester: i32,
    tier: Tier,
) -> Result<Model, LaunchError> {
    let profile_id = effective_profile_id(tx, agent_profile).await?;
    // A configured high executor resolves whenever its model row is visible
    // to Python's catalogue. Authorize and validate that choice afterwards so
    // a denied high provider never causes a fallback to standard.
    sqlx::query_as(
        "SELECT m.id, m.code, m.llm_name AS name,
                CASE WHEN $3::text='dispatch' THEN profile.text_low_reasoning_effort
                    WHEN $3::text='planner' OR selected.executor_high THEN profile.text_high_reasoning_effort
                    ELSE profile.text_standard_reasoning_effort END AS reasoning_effort,
                selected.executor_high,
                p.provider_type, p.catalog_code, p.base_url, NULLIF(p.api_key, '') IS NOT NULL AS has_key,
                COALESCE(left(p.api_key, 5) = 'gAAAA', false) AS encrypted_key
         FROM public.llm_profiles profile
         CROSS JOIN LATERAL (
             SELECT $3::text='executor_high' AND EXISTS (
                 SELECT FROM public.llms configured
                 WHERE configured.id=profile.text_high_llm_id AND configured.deleted_at IS NULL
             ) AS executor_high
         ) selected
         JOIN public.llms m ON m.id = CASE WHEN $3::text='dispatch' THEN profile.text_low_llm_id
            WHEN $3::text='planner' OR selected.executor_high THEN profile.text_high_llm_id
            ELSE profile.text_standard_llm_id END
         JOIN public.llm_providers p ON p.id = m.llm_provider_id
         WHERE profile.id = $1 AND ($3::text <> 'dispatch' OR profile.decision_llm_id IS NULL)
           AND m.deleted_at IS NULL AND NOT m.is_subscription
           AND m.resource_type = 'model' AND m.input_text AND m.output_text
           AND (m.primary_capability = 'chat' OR m.service_capabilities ? 'chat')
           AND p.deleted_at IS NULL AND p.is_active AND NULLIF(p.oauth_credentials, '') IS NULL
           AND (p.user_id IS NULL OR p.user_id = $2)
         FOR SHARE OF profile, m, p",
    )
    .bind(profile_id)
    .bind(requester)
    .bind(tier.code())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(LaunchError::Inference(InferenceError::ModelNotFound))
}

async fn load_policy(
    tx: &mut Transaction<'_, Postgres>,
    driver: &str,
) -> Result<ExecutionPolicy, LaunchError> {
    let policy = configuration::load_for_execution(tx, driver)
        .await
        .map_err(|error| match error {
            ReadError::InvalidStoredPolicy => LaunchError::Unsupported,
            ReadError::Database(error) => error.into(),
        })?;
    check_text_policy(&policy)?;
    Ok(policy)
}

impl AgentProfile {
    pub(super) fn system_prompt(&self) -> String {
        let name = format!("{} {}", self.first_name, self.last_name);
        format!(
            "Carry out the authorized objective using the tools offered for this Work. \
             Read the objective and profile as editorial HTML when present. Check results against the request, \
             correct recoverable errors and check prior effects before retrying. Respect denials and delivery rules. \
             If human input is essential, ask a focused question through an authorized interaction or state the missing decision. \
             Report what was achieved and what remains uncertain. Never claim an external action without a confirmed result.\n\n\
             Agent: {}\nPosition: {}\nPersonality: {}\nJob description: {}",
            name.trim(),
            self.job_title.as_deref().unwrap_or_default(),
            self.personality.as_deref().unwrap_or_default(),
            self.job_description.as_deref().unwrap_or_default(),
        )
    }
}

fn check_text_policy(policy: &ExecutionPolicy) -> Result<(), LaunchError> {
    // A text launch can apply a parallelism limit and an absolute deadline.
    // Keep custom stream limits on the execution path that enforces them.
    if policy.disabled_capabilities.contains("execute")
        || policy.disabled_capabilities.contains("streaming")
        || policy.idle_timeout_seconds.is_some()
        || policy.stream_close_timeout_seconds < 5.0
        || policy.max_message_bytes < 1_000_000
        || policy.max_result_bytes < 16_000_000
        || policy.max_stream_bytes < 64_000_000
    {
        return Err(LaunchError::Unsupported);
    }
    Ok(())
}

impl Model {
    fn resolve_effort(&self, override_value: Option<&str>) -> Result<Option<String>, LaunchError> {
        let value = match override_value.filter(|effort| !effort.trim().is_empty()) {
            Some(effort) => Some(normalized_effort(effort).ok_or(LaunchError::Inference(
                InferenceError::InvalidRequest("Invalid Work reasoning effort"),
            ))?),
            None => self.reasoning_effort.as_deref().and_then(normalized_effort),
        };
        Ok(value.map(str::to_owned))
    }

    fn check_supported(
        &self,
        driver: WorkDriver,
        can_decrypt: bool,
    ) -> Result<RigProtocol, LaunchError> {
        let protocol = RigProtocol::for_provider(&self.provider_type, self.catalog_code.as_deref())
            .map_err(LaunchError::Inference)?;
        if driver == WorkDriver::ClaudeEmbedded && protocol != RigProtocol::Anthropic {
            return Err(LaunchError::Inference(InferenceError::Unavailable(
                "Claude Agent requires a native Anthropic model",
            )));
        }
        // The worker verifies the real credential and endpoint before starting
        // a call. Admission only reads availability, never the secret itself.
        let allows_empty_key = protocol == RigProtocol::Ollama || self.catalog_code.is_none();
        if (!self.has_key && !allows_empty_key) || (self.encrypted_key && !can_decrypt) {
            return Err(LaunchError::Inference(InferenceError::Unavailable(
                "The model provider credential is unavailable",
            )));
        }
        Ok(protocol)
    }

    fn check_turn(
        &self,
        protocol: RigProtocol,
        reasoning_effort: Option<&str>,
        output: Output,
        purpose: &str,
        temperature: f64,
    ) -> Result<(), LaunchError> {
        // Check the configured transport's encoding locally. The inference
        // worker loads the actual key before making a request.
        let driver = RigDriver::new(RigProviderSettings {
            protocol,
            base_url: self.base_url.clone(),
            api_key: if self.has_key {
                "catalog-validation".into()
            } else {
                String::new()
            },
            model: self.name.clone(),
        })?;
        driver.validate_request(&InferenceRequest {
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
        })?;
        Ok(())
    }
}

async fn bounded_plan_limit(
    tx: &mut Transaction<'_, Postgres>,
    name: &str,
    default: usize,
    maximum: usize,
) -> Result<usize, LaunchError> {
    match parameter(tx, name).await? {
        None => Ok(default),
        Some(value) => value
            .trim()
            .parse::<usize>()
            .ok()
            .filter(|value| (1..=maximum).contains(value))
            .ok_or(LaunchError::Unsupported),
    }
}

async fn parameter(
    tx: &mut Transaction<'_, Postgres>,
    name: &str,
) -> Result<Option<String>, sqlx::Error> {
    Ok(
        sqlx::query_scalar("SELECT value FROM public.params WHERE name = $1 FOR SHARE")
            .bind(name)
            .fetch_optional(&mut **tx)
            .await?
            .flatten(),
    )
}

pub(in crate::app::work) fn normalized_effort(value: &str) -> Option<&'static str> {
    match value.trim().to_ascii_lowercase().as_str() {
        "none" => Some("none"),
        "minimal" | "low" => Some("low"),
        "medium" => Some("medium"),
        "high" => Some("high"),
        "xhigh" => Some("xhigh"),
        "max" => Some("max"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{database, settings::Settings};

    #[tokio::test]
    #[ignore = "requires the synchronized disposable Rust integration database"]
    async fn postgres_work_planner_uses_the_effective_profile_high_model_without_fallback()
    -> Result<(), Box<dyn std::error::Error>> {
        let settings = Settings::from_env()?;
        assert_eq!(settings.app_env, "test");
        assert_eq!(settings.database.name, "rust_test");
        let pool = database::pool(&settings.database);
        let mut tx = pool.begin().await?;
        let key = Uuid::new_v4().simple();
        let requester: i32 = sqlx::query_scalar(
            "INSERT INTO public.users (email,hashed_password,is_active)
             VALUES ($1,'synthetic',true) RETURNING id",
        )
        .bind(format!("planner-catalog-{key}@example.invalid"))
        .fetch_one(&mut *tx)
        .await?;
        let title: i32 = sqlx::query_scalar(
            "INSERT INTO public.titles (label,gender) VALUES ('Synthetic','F') RETURNING id",
        )
        .fetch_one(&mut *tx)
        .await?;
        // Use model identifiers with reasoning profiles in Rig. The catalogue
        // only validates encodings against this closed loopback endpoint.
        let provider: i32 = sqlx::query_scalar(
            "INSERT INTO public.llm_providers (name,catalog_code,base_url,api_key,user_id)
             VALUES ($1,'openai-api','http://127.0.0.1:1/v1','synthetic-planner-key',$2)
             ON CONFLICT (catalog_code) WHERE deleted_at IS NULL AND catalog_code <> 'openai-codex' DO UPDATE SET
                provider_type=EXCLUDED.provider_type,base_url=EXCLUDED.base_url,
                api_key=EXCLUDED.api_key,user_id=EXCLUDED.user_id,oauth_credentials=NULL,is_active=true
             RETURNING id",
        )
        .bind(format!("planner-catalog-{key}"))
        .bind(requester)
        .fetch_one(&mut *tx)
        .await?;
        let standard_code = format!("planner-standard-{key}");
        let high_code = format!("planner-high-{key}");
        let models = sqlx::query_as::<_, (i32, String)>(
            "INSERT INTO public.llms (llm_provider_id,code,llm_name,label)
             VALUES ($1,$2,'gpt-5.4','Synthetic standard'),
                    ($1,$3,'gpt-5.5','Synthetic high') RETURNING id,code",
        )
        .bind(provider)
        .bind(&standard_code)
        .bind(&high_code)
        .fetch_all(&mut *tx)
        .await?;
        let model_id = |wanted: &str| models.iter().find(|(_, code)| code == wanted).unwrap().0;
        let standard = model_id(&standard_code);
        let high = model_id(&high_code);
        let global: i32 = sqlx::query_scalar(
            "INSERT INTO public.llm_profiles
                (code,label,created_at,updated_at,text_standard_llm_id,text_high_llm_id,text_high_reasoning_effort)
             VALUES ($1,'Global synthetic profile',now(),now(),$2,$3,'medium') RETURNING id",
        )
        .bind(format!("planner-global-{key}"))
        .bind(standard)
        .bind(high)
        .fetch_one(&mut *tx)
        .await?;
        let assigned: i32 = sqlx::query_scalar(
            "INSERT INTO public.llm_profiles
                (code,label,created_at,updated_at,text_standard_llm_id,decision_llm_id,
                 text_standard_reasoning_effort)
             VALUES ($1,'Assigned synthetic profile',now(),now(),$2,$2,'low') RETURNING id",
        )
        .bind(format!("planner-assigned-{key}"))
        .bind(standard)
        .fetch_one(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO public.params (name,value)
             VALUES ('llm_profile_id',$1),('WORK_PLAN_MAX_DEPTH','2'),('WORK_PLAN_MAX_LEAVES','7')
             ON CONFLICT (name) DO UPDATE SET value=EXCLUDED.value",
        )
        .bind(global.to_string())
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO public.harness_execution_configurations (id, provider_code, revision, policy)
             VALUES ($1, 'internal', 1, $2)
             ON CONFLICT (provider_code) DO UPDATE SET policy = EXCLUDED.policy, deleted_at = NULL",
        )
        .bind(Uuid::new_v4())
        .bind(json!({"max_parallel_tasks": 3}))
        .execute(&mut *tx)
        .await?;
        let agent: i32 = sqlx::query_scalar(
            "INSERT INTO public.agents (code,user_id,title_id,first_name,last_name,profile_id)
             VALUES ($1,$2,$3,'Synthetic','Planner',$4) RETURNING id",
        )
        .bind(format!("planner-agent-{key}"))
        .bind(requester)
        .bind(title)
        .bind(assigned)
        .fetch_one(&mut *tx)
        .await?;
        assert!(matches!(
            resolve_planner(&mut tx, agent, requester, None, None).await,
            Err(LaunchError::Inference(InferenceError::ModelNotFound))
        ));
        assert!(matches!(
            resolve_synthesis(&mut tx, agent, requester, None, None).await,
            Err(LaunchError::Inference(InferenceError::ModelNotFound))
        ));
        let fallback = resolve_execution(&mut tx, agent, requester, Effort::High, None, None)
            .await
            .expect("an absent high executor uses the assigned standard model");
        assert_eq!(fallback.model_id, standard);
        assert_eq!(fallback.executor_profile_effort, Effort::Standard);
        assert_eq!(fallback.reasoning_effort.as_deref(), Some("low"));

        sqlx::query("UPDATE public.agents SET profile_id=NULL WHERE id=$1")
            .bind(agent)
            .execute(&mut *tx)
            .await?;
        let target = resolve_planner(&mut tx, agent, requester, None, None)
            .await
            .expect("the unassigned agent can use the current profile");
        assert_eq!(target.model_id, high);
        assert_eq!(target.model_code, high_code);
        assert_eq!(target.reasoning_effort.as_deref(), Some("medium"));
        assert_eq!((target.limits.max_depth, target.limits.max_leaves), (2, 7));
        assert_eq!(target.parallel_work_items, Some(3));
        let high_target = resolve_execution(&mut tx, agent, requester, Effort::High, None, None)
            .await
            .expect("the current profile's high executor");
        assert_eq!(high_target.model_id, high);
        assert_eq!(high_target.executor_profile_effort, Effort::High);
        assert_eq!(high_target.reasoning_effort.as_deref(), Some("medium"));
        let standard_target = resolve(&mut tx, agent, requester, None, None)
            .await
            .expect("the current profile's standard executor");
        assert_eq!(standard_target.model_id, standard);
        assert_eq!(standard_target.executor_profile_effort, Effort::Standard);
        assert_eq!(standard_target.parallel_work_items, Some(3));

        sqlx::query("UPDATE public.llms SET input_text=false WHERE id=$1")
            .bind(high)
            .execute(&mut *tx)
            .await?;
        assert!(matches!(
            resolve_execution(&mut tx, agent, requester, Effort::High, None, None).await,
            Err(LaunchError::Inference(InferenceError::ModelNotFound))
        ));
        sqlx::query("UPDATE public.llms SET input_text=true,deleted_at=now() WHERE id=$1")
            .bind(high)
            .execute(&mut *tx)
            .await?;
        let fallback =
            resolve_execution(&mut tx, agent, requester, Effort::High, Some("low"), None)
                .await
                .expect("a historized high model is not resolved");
        assert_eq!(fallback.model_id, standard);
        assert_eq!(fallback.executor_profile_effort, Effort::Standard);
        assert_eq!(fallback.reasoning_effort.as_deref(), Some("low"));

        let other_user: i32 = sqlx::query_scalar(
            "INSERT INTO public.users (email,hashed_password,is_active)
             VALUES ($1,'synthetic',true) RETURNING id",
        )
        .bind(format!("planner-private-{key}@example.invalid"))
        .fetch_one(&mut *tx)
        .await?;
        let private_provider: i32 = sqlx::query_scalar(
            "INSERT INTO public.llm_providers (name,base_url,api_key,user_id)
             VALUES ($1,'http://127.0.0.1:1/v1','synthetic-private-key',$2) RETURNING id",
        )
        .bind(format!("planner-private-{key}"))
        .bind(other_user)
        .fetch_one(&mut *tx)
        .await?;
        sqlx::query("UPDATE public.llms SET llm_provider_id=$2,deleted_at=NULL WHERE id=$1")
            .bind(high)
            .bind(private_provider)
            .execute(&mut *tx)
            .await?;
        assert!(matches!(
            resolve_execution(&mut tx, agent, requester, Effort::High, None, None).await,
            Err(LaunchError::Inference(InferenceError::ModelNotFound))
        ));

        sqlx::query("UPDATE public.llm_profiles SET text_high_llm_id=$2 WHERE id=$1")
            .bind(assigned)
            .bind(standard)
            .execute(&mut *tx)
            .await?;
        sqlx::query("UPDATE public.agents SET profile_id=$2 WHERE id=$1")
            .bind(agent)
            .bind(assigned)
            .execute(&mut *tx)
            .await?;
        let target = resolve_planner(&mut tx, agent, requester, Some("high"), None)
            .await
            .expect("the assigned high tier can coexist with a dedicated decision model");
        assert_eq!(target.model_id, standard);
        assert_eq!(target.reasoning_effort.as_deref(), Some("high"));
        let same_model =
            resolve_execution(&mut tx, agent, requester, Effort::High, Some("high"), None)
                .await
                .expect("both tiers may explicitly select the same model");
        assert_eq!(same_model.model_id, standard);
        assert_eq!(same_model.executor_profile_effort, Effort::High);
        assert_eq!(same_model.reasoning_effort.as_deref(), Some("high"));
        let synthesis = resolve_synthesis(&mut tx, agent, requester, Some("low"), None)
            .await
            .expect("synthesis uses the same profile high tier");
        assert_eq!(synthesis.model_id, standard);
        assert_eq!(synthesis.model_code, standard_code);
        assert_eq!(synthesis.reasoning_effort.as_deref(), Some("low"));
        assert_eq!(synthesis.parallel_work_items, target.parallel_work_items);
        assert_eq!(synthesis.deadline_seconds, target.deadline_seconds);
        tx.rollback().await?;
        Ok(())
    }
}
