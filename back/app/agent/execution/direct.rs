//! Adapt a validated, tool-free v1 submit to the installed Rig worker.
//! Neither prompt content nor a purpose is a source of execution authority.

use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::{
    app::{
        harness::{
            contracts::{
                InferenceError, InferenceOrigin, InferenceRequest, ModelParameters, Output,
                PromptMessage, PromptRole,
            },
            inference::InferenceFacade,
            structured_output::StructuredOutputSpec,
        },
        harnesses::configuration::{self, ExecutionPolicy},
        llm::{
            model_admission::prepare_direct_model,
            store::{InferenceAuthority, direct_deadline},
        },
    },
    core::{params::crypto::Encryption, user::Actor},
};

const INVALID: &str = "invalid_request";
const UNSUPPORTED: &str = "unsupported";

pub(super) async fn prepare(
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

async fn target_policy(
    tx: &mut Transaction<'_, Postgres>,
    target: &Value,
    required: Option<&Value>,
) -> Result<ExecutionPolicy, &'static str> {
    let (reference, policy, capabilities) = configuration::direct_internal_target(tx)
        .await
        .map_err(|_| "storage")?;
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
    .any(|key| limits.get(key).is_some_and(|number| counter(number).is_none()))
        || content["llm"]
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
mod tests {
    use super::*;
    use crate::app::llm::rig::{RigDriver, RigProtocol, RigProviderSettings};

    fn standalone() -> Value {
        let examples: Value = serde_json::from_str(include_str!("wire/examples.json")).unwrap();
        examples["standalone"][0].clone()
    }

    #[test]
    fn direct_projection_preserves_prompt_order_and_rejects_unsupported_content() {
        let mut frame = standalone();
        let native = translate(Uuid::new_v4(), &frame).unwrap();
        assert_eq!(native.llm_id, 7);
        assert_eq!(native.origin, InferenceOrigin::Standalone);
        assert!(matches!(native.output, Output::Json { .. }));
        InferenceFacade::validate(&native).unwrap();
        let prompts = &mut frame["content"]["prompts"];
        let current = prompts[0].take();
        *prompts = json!([
            {"kind":"system","parts":[{"kind":"text","format":"plain","text":"System"}]},
            {"kind":"history","role":"assistant","author_ref":"sample",
             "parts":[{"kind":"text","format":"plain","text":"Previously"}]},
            current
        ]);
        let native = translate(Uuid::new_v4(), &frame).unwrap();
        assert_eq!(native.system_prompt, "System");
        assert_eq!(native.history[0].role, PromptRole::Assistant);
        assert_eq!(native.history[0].content, "Previously");
        assert_eq!(native.prompt, "Extract the name Atlas.");
        for (path, option) in [
            (
                "/content/prompts/2/parts/0",
                json!({"kind":"resource","resource":{"uri":"document://synthetic"}}),
            ),
            (
                "/content/tools",
                json!([{"name":"example","description":"Example","arguments_schema":{}}]),
            ),
            (
                "/output",
                json!({"kind":"registered","contract":"unknown/v1","mode":"tool"}),
            ),
            ("/output/mode", json!("prompted")),
        ] {
            let mut unsupported = frame.clone();
            *unsupported.pointer_mut(path).unwrap() = option;
            assert_eq!(
                translate(Uuid::new_v4(), &unsupported).unwrap_err(),
                UNSUPPORTED
            );
        }
        frame["limits"]["tool_calls"] = json!(12);
        frame["limits"]["parallel_tools"] = json!(2);
        // A nonzero allowance does not require the use of any tools.
        assert!(translate(Uuid::new_v4(), &frame).is_ok());
        for field in ["context_tokens", "cost_usd"] {
            let mut unsupported = frame.clone();
            unsupported["limits"][field] = if field == "cost_usd" {
                json!("0")
            } else {
                json!(1)
            };
            assert_eq!(
                translate(Uuid::new_v4(), &unsupported).unwrap_err(),
                UNSUPPORTED
            );
        }
        frame["output"] = json!({
            "kind":"registered",
            "contract":crate::app::harness::structured_output::DOCUMENT_SUMMARY,
            "mode":"prompted"
        });
        let native = translate(Uuid::new_v4(), &frame).unwrap();
        InferenceFacade::validate(&native).unwrap();
        let prepared = InferenceFacade::request_for_driver(&native).unwrap();
        assert!(matches!(prepared.output, Output::Text));
        frame["content"]["prompts"]
            .as_array_mut()
            .unwrap()
            .swap(0, 1);
        assert_eq!(translate(Uuid::new_v4(), &frame).unwrap_err(), UNSUPPORTED);
    }

    #[tokio::test]
    async fn direct_preflight_rejects_provider_sampling_changes_without_sending() {
        let driver = RigDriver::new(RigProviderSettings {
            protocol: RigProtocol::Anthropic,
            base_url: "http://127.0.0.1:1/v1".into(),
            api_key: "synthetic-only".into(),
            model: "claude-sonnet-4-6".into(),
        })
        .unwrap();
        let mut frame = standalone();
        frame["output"] = json!({"kind":"text","format":"plain"});
        let mut native = translate(Uuid::new_v4(), &frame).unwrap();
        native.parameters.max_output_tokens = Some(64);
        driver.validate_direct_request(&native).unwrap();
        native.parameters.temperature = Some(1.5);
        assert!(driver.validate_direct_request(&native).is_err());
    }

    #[test]
    fn deadline_is_the_first_of_all_applicable_limits() {
        let now = Utc::now();
        let mut limits = json!({
            "deadline_at": now + chrono::Duration::seconds(30),
            "duration_ms": 12000, "idle_ms": 2000, "output_bytes": 1000
        });
        let policy = ExecutionPolicy {
            max_stream_bytes: 4096,
            max_message_bytes: 2048,
            stream_close_timeout_seconds: 0.5,
            execution_timeout_seconds: Some(5.0),
            idle_timeout_seconds: Some(3.0),
            ..Default::default()
        };
        constrain_limits(&mut limits, &policy).unwrap();
        assert_eq!(limits["idle_ms"], 2000);
        assert_eq!(limits["output_bytes"], 1000);
        assert_eq!(
            direct_deadline(&limits, now).unwrap(),
            Some(now + chrono::Duration::seconds(5))
        );
        // A later replay gets at most the remaining absolute allowance.
        assert_eq!(
            direct_deadline(&limits, now + chrono::Duration::seconds(28)).unwrap(),
            Some(now + chrono::Duration::seconds(30))
        );
        assert_eq!(
            direct_deadline(&limits, now + chrono::Duration::seconds(30)),
            Err(InferenceError::Deadline)
        );
    }

    #[tokio::test]
    #[ignore = "requires synchronized disposable PostgreSQL rust_test"]
    async fn postgres_agent_call_rechecks_harness_revision_and_effective_capabilities() {
        let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
            .await
            .unwrap();
        let mut tx = pool.begin().await.unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, String>("SELECT current_database()")
                .fetch_one(&mut *tx)
                .await
                .unwrap(),
            "rust_test",
        );
        sqlx::query(
            "INSERT INTO public.harness_execution_configurations(id, provider_code, revision, policy)
             VALUES($1,'internal',7,'{}')
             ON CONFLICT(provider_code) DO UPDATE SET revision=7,policy='{}',deleted_at=NULL",
        ).bind(Uuid::new_v4()).execute(&mut *tx).await.unwrap();
        let mut frame = json!({"direct_target":"driver:internal:7"});
        recheck_target(&mut tx, &frame).await.unwrap();
        assert!(
            target_policy(&mut tx, &frame["direct_target"], Some(&json!(["unknown"])))
                .await
                .is_err()
        );
        sqlx::query(
            "UPDATE public.harness_execution_configurations SET revision=8,
             policy=$1 WHERE provider_code='internal'",
        )
        .bind(json!({"disabled_capabilities":["taskless_runs"]}))
        .execute(&mut *tx)
        .await
        .unwrap();
        assert_eq!(
            recheck_target(&mut tx, &frame).await,
            Err(InferenceError::Forbidden)
        );
        frame["direct_target"] = json!("driver:internal:8");
        assert_eq!(
            recheck_target(&mut tx, &frame).await,
            Err(InferenceError::Forbidden)
        );
        tx.rollback().await.unwrap();
    }
}
