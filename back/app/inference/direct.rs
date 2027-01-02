//! Adapt a validated, tool-free v1 submit to the installed Rig worker.
//! Neither prompt content nor a purpose is a source of execution authority.
use crate::app::inference::rig::ModelDriver;

use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::{
    app::{
        inference::{
            contracts::{
                InferenceError, InferenceOrigin, InferenceRequest, ModelParameters, Output,
                PromptMessage, PromptRole,
            },
            facade::InferenceFacade,
            structured_output::StructuredOutputSpec,
        },
        inference::{
            model_admission::prepare_direct_model,
            store::{InferenceAuthority, direct_deadline},
        },
    },
    core::{crypto::Encryption, user::Actor},
};

const INVALID: &str = "invalid_request";
const UNSUPPORTED: &str = "unsupported";

pub(crate) async fn prepare(
    pool: &PgPool,
    key: Option<&Encryption>,
    actor: &Actor,
    id: Uuid,
    request: &Value,
) -> Result<(Value, InferenceAuthority, Option<DateTime<Utc>>), &'static str> {
    let mut native = translate(id, request)?;
    let mut limits = request["limits"].clone();
    for name in [
        "model_calls",
        "tool_calls",
        "duration_ms",
        "idle_ms",
        "output_bytes",
        "parallel_tools",
    ] {
        if let Some(value) = limits.get_mut(name) {
            *value = json!(counter(value).ok_or(INVALID)?);
        }
    }
    if let Some(target) = request.get("target_ref") {
        let mut tx = pool.begin().await.map_err(|_| "storage")?;
        let policy = target_policy(&mut tx, target, request.get("required_capabilities")).await?;
        tx.commit().await.map_err(|_| "storage")?;
        constrain_limits(&mut limits, &policy)?;
    }
    let duration = limits["duration_ms"].as_u64();
    native.deadline_seconds = duration.map(|ms| ms as f64 / 1000.0);
    InferenceFacade::validate(&native).map_err(InferenceError::code)?;
    let deadline = direct_deadline(&limits, Utc::now()).map_err(InferenceError::code)?;
    let model = prepare_direct_model(
        pool,
        key,
        native.llm_id,
        actor.user.id,
        request["start"] == "immediate",
    )
    .await
    .map_err(InferenceError::code)?;
    model
        .driver
        .validate_direct_request(&native)
        .map_err(|error| {
            if matches!(error, InferenceError::InvalidRequest(_)) {
                UNSUPPORTED
            } else {
                error.code()
            }
        })?;
    let mut frozen = serde_json::to_value(&native).map_err(|_| "storage")?;
    if let Some(target) = request.get("target_ref") {
        frozen["direct_target"] = target.clone();
    }
    frozen["api_request"] = json!({
        "request_limit": limits["model_calls"],
        "output_retries": 0,
        "allow_profile_fallback": false,
    });
    frozen["direct_limits"] = limits;
    let authority = InferenceAuthority {
        requester_user_id: Some(actor.user.id),
        authenticated_direct: true,
        api_token_label: actor.api_token_label.clone(),
        ..Default::default()
    };
    Ok((frozen, authority, deadline))
}

/// Freeze the selected role and token identity, never the secret or its hash.
/// A queued call may outlive the session that submitted it.
pub(crate) async fn bind_identity<'a>(
    db: impl sqlx::Executor<'a, Database = Postgres>,
    actor: &Actor,
    request: &mut Value,
) -> Result<(), InferenceError> {
    request["direct_agent_role"] = json!(actor.role_id);
    if let Some(hash) = actor.api_token_hash.as_deref() {
        let token = crate::core::user::lock_token_by_hash(db, actor.user.id, hash)
            .await
            .map_err(|_| InferenceError::Storage)?
            .ok_or(InferenceError::Forbidden)?;
        request["direct_token_ref"] = json!(token);
    }
    Ok(())
}

pub(crate) async fn recheck_grant(
    tx: &mut Transaction<'_, Postgres>,
    owner: i32,
    request: &Value,
) -> Result<(), InferenceError> {
    if request.get("direct_agent_role").is_none() {
        return Err(InferenceError::Forbidden);
    }
    let role = serde_json::from_value(request["direct_agent_role"].clone())
        .map_err(|_| InferenceError::Forbidden)?;
    if !crate::core::authorize::lock_any(tx, owner, role, &["LLM_API_ACCESS"])
        .await
        .map_err(|_| InferenceError::Storage)?
    {
        return Err(InferenceError::Forbidden);
    }
    if let Some(token) = request.get("direct_token_ref") {
        let token =
            serde_json::from_value::<i32>(token.clone()).map_err(|_| InferenceError::Forbidden)?;
        let valid = crate::core::user::lock_token(tx, owner, token)
            .await
            .map_err(|_| InferenceError::Storage)?;
        if valid.is_none() {
            return Err(InferenceError::Forbidden);
        }
    }
    recheck_target(tx, request).await
}

/// A prepared call may outlive its target configuration. Hold its revision
/// through the same transaction that authorizes a new physical send.
pub(crate) async fn recheck_target(
    tx: &mut Transaction<'_, Postgres>,
    request: &Value,
) -> Result<(), InferenceError> {
    if request["execution"]["level"] == "agent_call" || request.get("direct_target").is_some() {
        target_policy(tx, &request["direct_target"], None)
            .await
            .map_err(|code| match code {
                "storage" => InferenceError::Storage,
                _ => InferenceError::Forbidden,
            })?;
    }
    Ok(())
}

pub(crate) struct ExecutionPolicy {
    pub max_result_bytes: u64,
    pub execution_timeout_seconds: Option<f64>,
    pub idle_timeout_seconds: Option<f64>,
}

type Target = (String, ExecutionPolicy, std::collections::BTreeSet<&'static str>);
pub(crate) static TARGET: crate::core::events::Request<
    for<'a,'t> fn(&'a mut Transaction<'t, Postgres>) -> crate::core::events::Reply<'a, Result<Target, &'static str>>
> = crate::core::events::Request::new("inference.direct_target");

async fn target_policy(
    tx: &mut Transaction<'_, Postgres>,
    target: &Value,
    required: Option<&Value>,
) -> Result<ExecutionPolicy, &'static str> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    let (reference, policy, capabilities) = TARGET.emit(tx)
        .await
        .map_err(|_| "storage")??;
    if target.as_str() != Some(reference.as_str()) {
        return Err(UNSUPPORTED);
    }
    if !["execute", "taskless_runs", "streaming"]
        .iter()
        .all(|code| capabilities.contains(code))
        || required.and_then(Value::as_array).is_some_and(|codes| {
            codes.iter().any(|code| {
                code.as_str()
                    .is_none_or(|name| !capabilities.contains(name))
            })
        })
    {
        return Err(UNSUPPORTED);
    }
    Ok(policy)
}

fn constrain_limits(limits: &mut Value, policy: &ExecutionPolicy) -> Result<(), &'static str> {
    // The single-call adapter has no independent bridge message stream.
    // Result and time budgets still apply to the actual call.
    let mut cap = |key: &str, value: u64| {
        limits[key] = json!(limits[key].as_u64().unwrap_or(value).min(value));
    };
    cap("output_bytes", policy.max_result_bytes);
    for (field, timeout) in [
        ("duration_ms", policy.execution_timeout_seconds),
        ("idle_ms", policy.idle_timeout_seconds),
    ] {
        if let Some(seconds) = timeout {
            let ms = (seconds * 1000.0).ceil() as u64;
            cap(field, ms);
        }
    }
    Ok(())
}

// JSON Schema integers include integral values in exponential notation.
fn counter(number: &Value) -> Option<u64> {
    number.as_u64().or_else(|| {
        number
            .as_f64()
            .filter(|value| value.is_finite() && *value >= 0.0 && value.fract() == 0.0)
            .map(|value| value as u64)
    })
}

fn translate(id: Uuid, request: &Value) -> Result<InferenceRequest, &'static str> {
    let content = &request["content"];
    let limits = &request["limits"];
    // Schema integers can arrive in floating point notation. An option
    // the native counters cannot decode must not turn into an absent limit.
    if [
        "model_calls",
        "tool_calls",
        "output_bytes",
        "duration_ms",
        "idle_ms",
    ]
    .iter()
    .any(|key| {
        limits
            .get(key)
            .is_some_and(|number| counter(number).is_none())
    }) || content["llm"]
        .get("max_output_tokens")
        .is_some_and(|number| counter(number).is_none())
    {
        return Err(INVALID);
    }
    if !matches!(
        (request["level"].as_str(), request.get("target_ref")),
        (Some("llm_call"), None) | (Some("agent_call"), Some(_))
    ) || ["tools", "skills"]
        .iter()
        .any(|key| !content[key].as_array().is_some_and(Vec::is_empty))
        || request.get("context_ref").is_some()
        || request.get("fallback").is_some()
        || limits.get("context_tokens").is_some()
        || limits.get("cost_usd").is_some()
    {
        return Err(UNSUPPORTED);
    }
    if request["output"]["kind"] != "text"
        && request["required_capabilities"]
            .as_array()
            .is_some_and(|codes| codes.iter().any(|code| code == "streaming"))
    {
        // Structured candidates remain private until local validation.
        return Err(UNSUPPORTED);
    }
    if request["level"] == "llm_call"
        && request["required_capabilities"]
            .as_array()
            .is_some_and(|codes| {
                codes.iter().any(|code| {
                    !matches!(
                        code.as_str(),
                        Some("execute" | "streaming" | "cancellation" | "local_interrupt")
                    )
                })
            })
    {
        return Err(UNSUPPORTED);
    }
    let llm = &content["llm"];
    let mut native = InferenceRequest {
        run_id: id,
        llm_id: serde_json::from_value(llm["id"].clone()).map_err(|_| INVALID)?,
        origin: InferenceOrigin::Standalone,
        prompt: String::new(),
        system_prompt: String::new(),
        history: Vec::new(),
        parameters: ModelParameters {
            temperature: llm["temperature"].as_f64(),
            max_output_tokens: counter(&llm["max_output_tokens"]),
            top_p: llm["top_p"].as_f64(),
            additional: llm
                .get("reasoning_effort")
                .map(|value| ("reasoning_effort".to_owned(), value.clone()))
                .into_iter()
                .collect(),
        },
        purpose: request["purpose"].as_str().ok_or(INVALID)?.to_owned(),
        deadline_seconds: None,
        output: output(&request["output"])?,
    };
    // Rig has one preamble, ordered history, then one user message. Never
    // reorder a prompt to fit those slots or reinterpret a URI as text.
    let prompts = content["prompts"].as_array().ok_or(INVALID)?;
    for (position, prompt) in prompts.iter().enumerate() {
        let mut text = String::new();
        for part in prompt["parts"].as_array().ok_or(UNSUPPORTED)? {
            if part["kind"] != "text" {
                return Err(UNSUPPORTED);
            }
            text.push_str(part["text"].as_str().ok_or(INVALID)?);
        }
        match prompt["kind"].as_str() {
            Some("system") if native.history.is_empty() => {
                if !native.system_prompt.is_empty() {
                    native.system_prompt.push_str("\n\n");
                }
                native.system_prompt.push_str(&text);
            }
            Some("history") => native.history.push(PromptMessage {
                role: match prompt["role"].as_str() {
                    Some("user") => PromptRole::User,
                    Some("assistant") => PromptRole::Assistant,
                    _ => return Err(INVALID),
                },
                content: text,
            }),
            Some("current") if position + 1 == prompts.len() => native.prompt = text,
            _ => return Err(UNSUPPORTED),
        }
    }
    Ok(native)
}

fn output(spec: &Value) -> Result<Output, &'static str> {
    match spec["kind"].as_str() {
        Some("text") => Ok(Output::Text),
        Some("json") => {
            let name = spec["name"].as_str().ok_or(INVALID)?.to_owned();
            let schema = spec["schema"].clone();
            match spec["mode"].as_str() {
                Some("native") => Ok(Output::Json { name, schema }),
                Some("tool") => Ok(Output::ToolJson { name, schema }),
                _ => Err(UNSUPPORTED),
            }
        }
        Some("registered") => {
            let contract = spec["contract"].as_str().ok_or(INVALID)?;
            let mode = serde_json::from_value(spec["mode"].clone()).map_err(|_| INVALID)?;
            let context = spec["context"].as_object().cloned().unwrap_or_default();
            let spec = StructuredOutputSpec::specification(contract, mode, context)
                .map_err(|_| UNSUPPORTED)?;
            Ok(Output::Registered { spec })
        }
        _ => Err(UNSUPPORTED),
    }
}

#[cfg(test)]
#[path = "tests/direct/mod.rs"]
mod tests;
