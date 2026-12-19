//! Detached Lab evaluations use the regular physical inference journal. Each
//! semantic retry has its own operation and shares the same Lab correlation.
use super::RunClaim;
use crate::{
    app::{
        agent::execution::{matches_owned_input, submit_owned_in},
        harness::{
            contracts::{
                AIResult, InferenceOrigin, InferenceRequest, ModelParameters, Output,
                PromptMessage, PromptRole,
            },
            decision::DecisionQuestions,
            inference::InferenceFacade,
        },
        llm::{
            self, cost,
            store::{InferenceAuthority, InferenceState, InferenceStore},
        },
    },
    core::http::AppState,
};
use futures_util::FutureExt;
use serde_json::{Value, json};
use std::time::Duration;
use uuid::Uuid;

mod binding;
pub(super) use binding::validate_binding;
pub(crate) use binding::{authorize_inference, owns_inference};

const STORAGE: &str = "The inference journal is unavailable.";
const FAILED: &str = "The Lab inference did not complete successfully.";

pub(super) struct Outcome {
    pub output: Result<Value, String>,
    pub cost: f64,
    pub accounting: Value,
}

pub(super) fn empty_accounting() -> Value {
    cost::summary(&[])
}

pub(super) fn merge_accounting(items: &[Value]) -> Value {
    let mut ids = std::collections::HashSet::new();
    let entries = items
        .iter()
        .filter_map(|item| item["entries"].as_array())
        .flatten()
        .filter_map(|entry| serde_json::from_value::<cost::Call>(entry.clone()).ok())
        .filter(|entry| ids.insert(entry.call_id))
        .collect::<Vec<_>>();
    cost::summary(&entries.iter().collect::<Vec<_>>())
}

async fn receipts(state: &AppState, id: Uuid) -> Result<Value, String> {
    let rows = sqlx::query_as::<_, cost::CostRow>(
        "SELECT c.id AS call_id,c.purpose,c.status,c.cost,c.inference_cost,
         c.cost_estimated,c.is_subscription,c.usage->'_galaris_cost' AS evidence
         FROM public.llm_inference_attempts a
         JOIN public.llm_calls c ON c.inference_attempt_id=a.id
         WHERE a.inference_id=$1 ORDER BY a.number,c.started_at,c.id",
    )
    .bind(id)
    .fetch_all(&state.pool)
    .await
    .map_err(|_| STORAGE)?;
    let entries = rows.into_iter().filter_map(cost::call).collect::<Vec<_>>();
    Ok(cost::summary(&entries.iter().collect::<Vec<_>>()))
}

fn request(run: &RunClaim, system: &str, prompt: &str, output: Output) -> InferenceRequest {
    let judge = run.phase == "judgment";
    let config = if judge {
        run.judgment_configuration.as_ref()
    } else {
        run.case_snapshot.as_ref()
    };
    let effort = config.and_then(|v| v["reasoning_effort"].as_str());
    let temperature = match run.mechanism.as_str() {
        _ if run.phase == "synthetic" => Some(0.7),
        _ if run.phase == "analysis" => Some(0.1),
        _ if run.phase == "process" => Some(0.3),
        "work_analysis" if !judge => Some(0.1),
        _ => Some(0.0),
    };
    InferenceRequest {
        run_id: Uuid::new_v4(),
        llm_id: 0,
        origin: InferenceOrigin::Standalone,
        prompt: prompt.to_owned(),
        system_prompt: system.to_owned(),
        history: vec![],
        parameters: ModelParameters {
            temperature,
            max_output_tokens: if run.phase == "synthetic" {
                Some(24_000)
            } else {
                (!judge && run.phase != "analysis" && run.mechanism == "dispatcher").then_some(256)
            },
            additional: effort
                .map(|v| ("reasoning_effort".into(), json!(v)))
                .into_iter()
                .collect(),
            ..Default::default()
        },
        output,
        purpose: String::new(),
        deadline_seconds: Some(120.0),
    }
}

async fn execute(
    state: &AppState,
    run: &RunClaim,
    request: &mut InferenceRequest,
    tools: Option<&Value>,
    total: &mut Outcome,
) -> Result<AIResult, String> {
    let id = request.run_id;
    let store = InferenceStore::new(state.pool.clone());
    let mut tx = state.pool.begin().await.map_err(|_| STORAGE)?;
    let (mut frozen, authority) = binding::prepare(&mut tx, run, request).await?;
    if let Some(turn) = tools {
        frozen["lab_functions"] = turn.clone();
    }
    submit_owned_in(&store, &mut tx, id, &frozen, &authority, false)
        .await
        .map_err(|_| STORAGE)?;
    tx.commit().await.map_err(|_| STORAGE)?;
    // Keep the large transport future off the scheduler stack. The physical
    // call owns its handles and is dropped with the current lease.
    let transport = state.clone();
    let execution = async move {
        let journal = InferenceStore::new(transport.pool.clone());
        llm::worker::execute(
            id,
            &journal,
            &transport.pool,
            transport.encryption.as_deref(),
            &transport.shutdown,
        )
        .await
    }
    .boxed()
    .await;
    // The shared consumer may have acquired the operation first. Read only
    // status while waiting, even for a large captured dataset or retry.
    let status = tokio::time::timeout(Duration::from_secs(130), async {
        execution.map_err(|_| STORAGE)?;
        let mut changes = llm::store::Changes::new(id);
        loop {
            let status = sqlx::query_scalar::<_, InferenceState>(
                "SELECT status::text FROM public.llm_inferences WHERE id=$1",
            )
            .bind(id)
            .fetch_one(&state.pool)
            .await
            .map_err(|_| STORAGE)?;
            if status.is_terminal() {
                return Ok::<_, &str>(status);
            }
            tokio::select! {
                _=state.shutdown.cancelled()=>return Err(FAILED),
                _=changes.changed()=>{}
                _=tokio::time::sleep(crate::app::signals::fallback(Duration::from_secs(1)))=>{}
            }
        }
    })
    .await
    .map_err(|_| FAILED);
    // A failed read of the accepted answer must not erase a paid attempt.
    let summary = receipts(state, id).await?;
    total.cost += summary["recorded_cost"].as_f64().ok_or(STORAGE)?;
    total.accounting = merge_accounting(&[total.accounting.take(), summary]);
    let status = status??;
    if !matches!(status, InferenceState::Completed | InferenceState::Failed) {
        return Err(FAILED.into());
    }
    let mut tx = state.pool.begin().await.map_err(|_| STORAGE)?;
    let (saved, owner, settled, result) = store
        .terminal_in(&mut tx, id)
        .await
        .map_err(|_| STORAGE)?
        .ok_or(FAILED)?;
    tx.commit().await.map_err(|_| STORAGE)?;
    if owner != authority || status != settled || !matches_owned_input(&saved, &frozen) {
        return Err(FAILED.into());
    }
    Ok(result)
}

fn output(result: AIResult, kind: &Output, tools: bool) -> Result<Value, String> {
    if !result.success {
        return Err(FAILED.into());
    }
    if tools {
        let calls=result.messages.iter().filter(|message|message.tool_arguments.is_some())
            .map(|message|json!({"name":message.tool_name,"id":message.tool_call_external_id,"arguments":message.tool_arguments}))
            .collect::<Vec<_>>();
        if !calls.is_empty() {
            return Ok(json!({"tool_calls":calls}));
        }
    }
    match kind {
        Output::Text => Ok(Value::String(result.result)),
        _ => result.structured_output.ok_or_else(|| FAILED.into()),
    }
}

fn storable(value: &Value) -> bool {
    match value {
        Value::String(s) => !s.contains('\0'),
        Value::Array(values) => values.iter().all(storable),
        Value::Object(object) => object.iter().all(|(k, v)| !k.contains('\0') && storable(v)),
        _ => true,
    }
}

async fn evaluate(
    state: &AppState,
    run: &RunClaim,
    mut request: InferenceRequest,
    tools: Option<&Value>,
    validate: impl Fn(Value) -> Result<Value, String>,
) -> Outcome {
    let mut total = Outcome {
        output: Err(FAILED.into()),
        cost: 0.,
        accounting: empty_accounting(),
    };
    let attempts = match request.output {
        Output::Json { .. } if matches!(run.phase.as_str(), "judgment" | "synthetic" | "work" | "analysis" | "process") => 3,
        Output::Json { .. } => 2,
        _ => 1,
    };
    for index in 0..attempts {
        let result = match execute(state, run, &mut request, tools, &mut total)
            .boxed()
            .await
        {
            Ok(result) => result,
            Err(error) => {
                total.output = Err(error);
                break;
            }
        };
        if tools.is_some() {
            for key in ["lab_first_output_seconds", "lab_first_text_seconds"] {
                if let Some(latency) = result.metadata.get(key) {
                    total.accounting[key] = latency.clone();
                }
            }
        }
        let rejected = result.metadata.get("lab_output_rejected") == Some(&Value::Bool(true));
        if !result.success && !rejected {
            total.output = Err(FAILED.into());
            break;
        }
        let previous = result.structured_output.as_ref().map(Value::to_string);
        total.output = if rejected {
            Err("Return valid JSON matching the requested schema.".into())
        } else {
            output(result, &request.output, tools.is_some()).and_then(|value| {
                if !storable(&value) {
                    return Err("Remove null characters from the result.".into());
                }
                validate(value)
            })
        };
        let Err(feedback) = &total.output else { break };
        if index + 1 == attempts {
            break;
        }
        if request.history.is_empty() {
            request.history.push(PromptMessage {
                role: PromptRole::User,
                content: request.prompt.clone(),
            });
        }
        if let Some(content) = previous {
            request.history.push(PromptMessage {
                role: PromptRole::Assistant,
                content,
            });
        }
        request.history.push(PromptMessage {
            role: PromptRole::OutputRetryFeedback,
            content: format!(
                "Return a corrected structured result. {}",
                feedback.chars().take(2000).collect::<String>()
            ),
        });
        request.run_id = Uuid::new_v4();
    }
    total
}

pub(super) async fn structured_with(
    state: &AppState,
    run: &RunClaim,
    system: &str,
    prompt: &str,
    schema: &Value,
    validate: impl Fn(Value) -> Result<Value, String>,
) -> Outcome {
    let output = Output::Json {
        name: "lab_result".into(),
        schema: schema.clone(),
    };
    evaluate(
        state,
        run,
        request(run, system, prompt, output),
        None,
        validate,
    )
    .await
}

pub(super) async fn decision(
    state: &AppState,
    run: &RunClaim,
    system: &str,
    prompt: &str,
    questions: DecisionQuestions,
) -> Outcome {
    evaluate(
        state,
        run,
        request(run, system, prompt, Output::Decision { questions }),
        None,
        Ok,
    )
    .await
}

pub(super) async fn text(state: &AppState, run: &RunClaim, system: &str, prompt: &str) -> Outcome {
    evaluate(
        state,
        run,
        request(run, system, prompt, Output::Text),
        None,
        Ok,
    )
    .await
}

pub(super) async fn tool_turn(
    state: &AppState,
    run: &RunClaim,
    system: &str,
    prompt: &str,
    turn: &Value,
) -> Outcome {
    evaluate(
        state,
        run,
        request(run, system, prompt, Output::Text),
        Some(turn),
        Ok,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thinking_is_not_a_tool_proposal() {
        use crate::app::harness::contracts::AIMessage;
        let request = request(&RunClaim::default(), "system", "prompt", Output::Text);
        let mut result = AIResult::new(&request);
        result
            .messages
            .push(AIMessage::thinking("Synthetic thought".into(), "trace"));
        result.result = "Final response".into();
        assert_eq!(
            output(result.clone(), &Output::Text, true).unwrap(),
            "Final response"
        );
        let mut proposal = AIMessage::text(String::new(), "trace2");
        proposal.tool_name = Some("lookup".into());
        proposal.tool_call_external_id = Some("one".into());
        proposal.tool_arguments = Some(Default::default());
        result.messages.push(proposal);
        assert_eq!(
            output(result, &Output::Text, true).unwrap(),
            json!({"tool_calls":[{"id":"one","name":"lookup","arguments":{}}]})
        );
    }

    #[test]
    fn retries_keep_failed_charges_without_double_billing_calls() {
        let billed = |status: &str, amount: f64| cost::Call {
            call_id: Uuid::new_v4(),
            purpose: Some("lab.mechanism_judge".into()),
            status: status.into(),
            cost: Some(amount),
            inference_cost: Some(amount),
            quality: "exact".into(),
            inference_quality: "exact".into(),
            source: "provider".into(),
        };
        let rejected = billed("failed", 0.125);
        let accepted = billed("completed", 0.25);
        let merged = merge_accounting(&[
            empty_accounting(),
            cost::summary(&[&rejected]),
            cost::summary(&[&rejected, &accepted]),
        ]);
        assert_eq!(merged["calls"], 2);
        assert_eq!(merged["failed_calls"], 1);
        assert_eq!(merged["total_cost"], 0.375);
        assert!(empty_accounting()["total_cost"].is_null());
    }

    #[test]
    fn structured_outputs_reject_embedded_nuls_before_publication() {
        assert!(!storable(&json!({"summary":["bad\0value"]})));
        assert!(!storable(&json!({"bad\0key":null})));
        assert!(storable(&json!({"summary":["literal \\u0000",null]})));
    }
}
