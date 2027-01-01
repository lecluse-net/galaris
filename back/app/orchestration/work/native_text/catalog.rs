//! Freeze the driver for the current phase, execution model and limits.

use sqlx::{Postgres, Transaction};

use super::super::native_plan::{MAX_PLAN_LEAVES, planning_output};
use super::{LaunchError, WorkDriver};
pub(super) use crate::app::inference::model_admission::work::DispatchTargets;
use crate::app::{agent::ConversationProfile, inference::model_admission::work::{self, Model}};
use crate::{
    app::{
        harnesses::DriverPolicy,
        dispatch::{
            DispatchSelection, Effort, WorkConstraints, plan::PlanLimits,
            work_dispatch,
        },
        inference::contracts::{InferenceError, ModelSetting, Output},
        harnesses::configuration::{self, ExecutionPolicy, ReadError},
        inference::{
            model_admission::decision::{
                DecisionProfileBinding, resolve_work_dispatch_decision_in,
            },
        },
    },
    core::crypto::Encryption,
};

pub(in crate::app::orchestration::work) struct Target {
    pub profile: i32,
    pub driver: WorkDriver,
    pub executor_driver: WorkDriver,
    pub model_id: i32,
    pub model_code: String,
    pub executor_profile_effort: Effort,
    pub reasoning_effort: Option<String>,
    pub system_prompt: String,
    pub request_limit: u32,
    pub parallel_work_items: Option<i64>,
    pub deadline_seconds: Option<f64>,
}

pub(in crate::app::orchestration::work) struct DispatchModel {
    pub targets: DispatchTargets,
    pub model_id: i32,
    pub model_code: String,
    pub reasoning_effort: Option<String>,
    pub decision: Option<DecisionProfileBinding>,
}

/// Recheck the live routing choices at publication or retry. A frozen
/// target alone never authorizes a successor.
pub(super) async fn dispatch_targets(
    tx: &mut Transaction<'_, Postgres>,
    agent_id: i32,
) -> Result<DispatchTargets, LaunchError> {
    let agent = embedded_agent(tx, agent_id).await?;
    let profile = effective_profile_id(tx, agent.profile_id).await?;
    work::dispatch_targets(tx, profile).await?.ok_or(LaunchError::Unsupported)
}

pub(in crate::app::orchestration::work) struct PlannerTarget {
    pub model_id: i32,
    pub model_code: String,
    pub reasoning_effort: Option<String>,
    pub limits: PlanLimits,
    pub deadline_seconds: Option<f64>,
}

pub(in crate::app::orchestration::work) struct SynthesisTarget {
    pub model_id: i32,
    pub model_code: String,
    pub reasoning_effort: Option<String>,
    pub parallel_work_items: Option<i64>,
    pub deadline_seconds: Option<f64>,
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

pub(in crate::app::orchestration::work) async fn resolve(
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

pub(in crate::app::orchestration::work) async fn resolve_execution(
    tx: &mut Transaction<'_, Postgres>,
    agent_id: i32,
    requester: i32,
    requested: Effort,
    reasoning_override: Option<&str>,
    encryption: Option<&Encryption>,
) -> Result<Target, LaunchError> {
    resolve_target(tx, agent_id, requester, requested, reasoning_override, encryption, WorkDriver::Internal).await
}

pub(in crate::app::orchestration::work) async fn resolve_target(
    tx: &mut Transaction<'_, Postgres>,
    agent_id: i32,
    requester: i32,
    requested: Effort,
    reasoning_override: Option<&str>,
    encryption: Option<&Encryption>,
    driver: WorkDriver,
) -> Result<Target, LaunchError> {
    let agent = embedded_agent(tx, agent_id).await?;
    let tier = match requested {
        Effort::Standard => Tier::Standard,
        Effort::High => Tier::ExecutorHigh,
    };
    let profile = effective_profile_id(tx, agent.profile_id).await?;
    let model = load_model(tx, profile, requester, tier).await?;
    let protocol = model.check_supported(encryption.is_some())?;
    if requested == Effort::High && !model.executor_high {
        tracing::warn!(agent_id, profile, "No active High text model. Using the profile's Standard text model for execution.");
    }
    // The provider determines the physical transport, never the Work harness.
    // Dispatch remains a structured inference. Existing turns keep their driver.
    let executor_driver = WorkDriver::ClaudeEmbedded;
    if driver == WorkDriver::ClaudeEmbedded && encryption.is_none() {
        return Err(LaunchError::Unsupported);
    }
    let policy = load_policy(tx, driver.code()).await?;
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
    let request_limit = crate::app::inference::embedded_limit::limits(tx, false).await?.0;
    let parallel_work_items = policy.max_parallel_work_items;
    Ok(Target {
        profile,
        driver,
        executor_driver,
        model_id: model.id,
        model_code: model.code,
        executor_profile_effort: if model.executor_high {
            Effort::High
        } else {
            Effort::Standard
        },
        reasoning_effort,
        system_prompt: system_prompt(tx, agent_id, &agent).await?,
        parallel_work_items,
        request_limit,
        deadline_seconds: policy.execution_timeout_seconds,
    })
}

pub(in crate::app::orchestration::work) async fn resolve_dispatch(
    tx: &mut Transaction<'_, Postgres>,
    agent_id: i32,
    requester: i32,
    encryption: Option<&Encryption>,
) -> Result<Option<DispatchModel>, LaunchError> {
    let agent = embedded_agent(tx, agent_id).await?;
    let profile = effective_profile_id(tx, agent.profile_id).await?;
    resolve_dispatch_profile(tx, profile, requester, encryption).await
}

/// The executor and dispatcher share an agent/profile lock for one admission.
/// No profile, provider or access decision is kept after the transaction.
pub(in crate::app::orchestration::work) async fn resolve_dispatch_profile(
    tx: &mut Transaction<'_, Postgres>,
    profile: i32,
    requester: i32,
    encryption: Option<&Encryption>,
) -> Result<Option<DispatchModel>, LaunchError> {
    let decision = resolve_work_dispatch_decision_in(tx, encryption, profile, requester).await?;
    let targets = work::dispatch_targets(tx, profile).await?.ok_or(LaunchError::Unsupported)?;
    if let Some((binding, model_code)) = decision {
        return Ok(Some(DispatchModel {
            targets,
            model_id: binding.primary_llm_id(),
            model_code,
            reasoning_effort: binding.reasoning_effort.clone(),
            decision: Some(binding),
        }));
    }
    // A configured but inaccessible model must not trigger the direct fallback.
    if targets.decision.is_none() && targets.low.is_none() {
        return Ok(None);
    }
    let model = load_model(tx, profile, requester, Tier::Dispatch).await?;
    let protocol = model.check_supported(encryption.is_some())?;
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
        crate::app::orchestration::dispatch_output::output(&choices)?,
        "agent.dispatch",
        0.0,
    )?;
    Ok(Some(DispatchModel {
        targets,
        model_id: model.id,
        model_code: model.code,
        reasoning_effort,
        decision: None,
    }))
}

pub(in crate::app::orchestration::work) async fn resolve_planner(
    tx: &mut Transaction<'_, Postgres>,
    agent_id: i32,
    requester: i32,
    reasoning_override: Option<&str>,
    encryption: Option<&Encryption>,
) -> Result<PlannerTarget, LaunchError> {
    let (model, policy) = load_internal_high(tx, agent_id, requester).await?;
    let protocol = model.check_supported(encryption.is_some())?;
    let reasoning_effort = model.resolve_effort(reasoning_override)?;
    model.check_turn(
        protocol,
        reasoning_effort.as_deref(),
        planning_output(),
        "agent.planning",
        0.0,
    )?;
    let limits = crate::core::params::lock_stored_values(
        tx,
        &["WORK_PLAN_MAX_DEPTH", "WORK_PLAN_MAX_LEAVES"],
    ).await?;
    Ok(PlannerTarget {
        model_id: model.id,
        model_code: model.code,
        reasoning_effort,
        limits: PlanLimits {
            max_depth: bounded_plan_limit(limits.get("WORK_PLAN_MAX_DEPTH"), 3, 10)?,
            max_leaves: bounded_plan_limit(limits.get("WORK_PLAN_MAX_LEAVES"), 200, MAX_PLAN_LEAVES)?,
            parent_depth: 0,
        },
        deadline_seconds: policy.execution_timeout_seconds,
    })
}

pub(in crate::app::orchestration::work) async fn resolve_synthesis(
    tx: &mut Transaction<'_, Postgres>,
    agent_id: i32,
    requester: i32,
    reasoning_override: Option<&str>,
    encryption: Option<&Encryption>,
) -> Result<SynthesisTarget, LaunchError> {
    let (model, policy) = load_internal_high(tx, agent_id, requester).await?;
    let protocol = model.check_supported(encryption.is_some())?;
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
    let agent = embedded_agent(tx, agent_id).await?;
    let policy = load_policy(tx, "internal").await?;
    let profile = effective_profile_id(tx, agent.profile_id).await?;
    let model = load_model(tx, profile, requester, Tier::Planner).await?;
    Ok((model, policy))
}

pub(super) async fn embedded_agent(
    tx: &mut Transaction<'_, Postgres>,
    agent_id: i32,
) -> Result<ConversationProfile, LaunchError> {
    crate::app::agent::lock_work_profile(tx, agent_id, false)
        .await?
        .ok_or(LaunchError::Unsupported)
}

async fn effective_profile_id(
    tx: &mut Transaction<'_, Postgres>,
    agent_profile: Option<i32>,
) -> Result<i32, LaunchError> {
    match agent_profile {
        Some(profile_id) => Some(profile_id),
        None => crate::core::params::lock_stored_value(tx, "llm_profile_id")
            .await?
            .and_then(|value| value.trim().parse::<i32>().ok()),
    }
    .ok_or_else(|| {
        let error = InferenceError::MissingModel(ModelSetting::Profile);
        tracing::warn!(%error, "Cannot select the Work model profile");
        LaunchError::Inference(error)
    })
}

async fn load_model(
    tx: &mut Transaction<'_, Postgres>,
    profile: i32,
    requester: i32,
    tier: Tier,
) -> Result<Model, LaunchError> {
    if let Some(model) = work::load_model(tx, profile, requester, tier.code()).await? {
        return Ok(model);
    }
    // A configured but inaccessible provider must remain indistinguishable
    // from an unavailable model. Only diagnose an unassigned slot.
    let setting = match work::dispatch_targets(tx, profile).await? {
        None => ModelSetting::Profile,
        Some(targets) => match tier {
            Tier::Standard if targets.standard.is_none() => ModelSetting::Standard,
            Tier::Planner if targets.high.is_none() => ModelSetting::High,
            Tier::ExecutorHigh if targets.high.is_none() && targets.standard.is_none() => ModelSetting::High,
            Tier::Dispatch if targets.low.is_none() && targets.decision.is_none() => ModelSetting::Low,
            _ => return Err(LaunchError::Inference(InferenceError::ModelNotFound)),
        },
    };
    let error = InferenceError::MissingModel(setting);
    tracing::warn!(profile, phase = tier.code(), %error, "Cannot select the required Work model");
    Err(error.into())
}

pub(super) async fn load_policy(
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

pub(super) async fn system_prompt(tx: &mut Transaction<'_, Postgres>, agent_id: i32, agent: &ConversationProfile) -> Result<String, sqlx::Error> {
    let instructions = crate::app::orchestration::prompts::render(tx, agent_id, "work", &[
        "ai.galaris-operating-prompt", "ai.executor-system-prompt",
    ]).await?;
    let name = format!("{} {}", agent.first_name, agent.last_name);
    Ok(format!(
        "{instructions}\n\nAgent: {}\nPosition: {}\nPersonality: {}\nJob description: {}",
        name.trim(),
        agent.job_title.as_deref().unwrap_or_default(),
        agent.personality.as_deref().unwrap_or_default(),
        agent.job_description.as_deref().unwrap_or_default(),
    ))
}

fn check_text_policy(policy: &ExecutionPolicy) -> Result<(), LaunchError> {
    // A native text launch has no remote harness stream to close. Stream
    // budgets belong to the transport that actually consumes those frames.
    if policy.disabled_capabilities.contains("execute")
        || policy.disabled_capabilities.contains("streaming")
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
}

#[cfg(test)]
include!("../../tests/work/native_text/catalog/cases.rs");

fn bounded_plan_limit(
    value: Option<&Option<String>>,
    default: usize,
    maximum: usize,
) -> Result<usize, LaunchError> {
    match value.and_then(Option::as_deref) {
        None => Ok(default),
        Some(value) => value
            .trim()
            .parse::<usize>()
            .ok()
            .filter(|value| (1..=maximum).contains(value))
            .ok_or(LaunchError::Unsupported),
    }
}

pub(in crate::app::orchestration::work) fn normalized_effort(value: &str) -> Option<&'static str> {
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
#[path = "../../tests/work/native_text/catalog/mod.rs"]
mod tests;
