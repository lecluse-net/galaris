//! Evaluate the detached, frozen case only. The worker owns lease renewal and
//! publication; the judge never runs in this phase.
use super::{
    CaseEvaluation, RunClaim,
    inference::{self, Outcome},
    scoring,
};
use crate::{
    app::lab::{
        datasets::{case_edit, preview},
        mcp::REGISTRY,
    },
    core::http::AppState,
};
use serde_json::{Value, json};
use std::time::Instant;
use uuid::Uuid;

mod decisions;
pub(in crate::app::lab) mod executor;
mod generation;
pub(in crate::app::lab) mod objective_checks;
#[cfg(test)]
mod tests;

pub(super) fn supports(mechanism: &str, decision: bool) -> bool {
    match mechanism {
        "planner" | "work_analysis" | "outcome_reflection" | "dispatcher" => true,
        "goal_tracking" => decision,
        "memory_extraction" | "topic_classification" => generation::supports(mechanism, decision),
        "work_executor" | "conversation_executor" | "voice_executor" => {
            executor::supports(mechanism, decision)
        }
        _ => false,
    }
}

fn descriptor(key: &str) -> Result<&'static Value, String> {
    REGISTRY
        .iter()
        .find(|m| m["key"] == key)
        .ok_or_else(|| "Unknown Lab mechanism".to_owned())
}

fn prompts(run: &RunClaim) -> Result<(String, String), String> {
    let snapshot = run.case_snapshot.as_ref().ok_or("Missing frozen case")?;
    let native = snapshot
        .get("resolved_input")
        .ok_or("Missing frozen case input")?;
    let config = if run.mechanism == "planner" {
        &run.configuration_snapshot["planner_configuration"]
    } else {
        &run.configuration_snapshot
    };
    preview::prompts(&run.mechanism, config, native)
        .map_err(|_| "Invalid frozen Lab prompt or input".to_owned())
}

pub(super) async fn evaluate(
    state: &AppState,
    run: &RunClaim,
    observations: &mut Value,
) -> Result<Outcome, String> {
    let key = run.mechanism.as_str();
    let snapshot = run
        .case_snapshot
        .as_ref()
        .ok_or("A case is required for inference")?;
    let decision = inference::validate_binding(state, run).await?;
    let native = snapshot
        .get("resolved_input")
        .filter(|input| input.is_object())
        .ok_or("Missing frozen case input")?;
    if !supports(key, decision) {
        return Err("Unsupported candidate model for this Lab mechanism".into());
    }
    match key {
        "memory_extraction" | "topic_classification" => {
            return Ok(generation::evaluate(state, run, observations, decision).await);
        }
        "work_executor" | "conversation_executor" | "voice_executor" => {
            return Ok(executor::evaluate(state, run, observations).await);
        }
        _ => {}
    }
    let (system, prompt) = prompts(run)?;
    match key {
        "dispatcher" => decisions::dispatcher(state, run, native, &system, &prompt, decision).await,
        "goal_tracking" => decisions::goal(state, run, &system, &prompt).await,
        "planner" | "work_analysis" | "outcome_reflection" => {
            let schema = &descriptor(key)?["algorithm"]["output_schema"];
            Ok(
                inference::structured_with(state, run, &system, &prompt, schema, |value| {
                    case_edit::validate_output(key, value)
                        .map_err(|_| format!("Invalid {key} output"))
                })
                .await,
            )
        }
        _ => Err("Unknown Lab mechanism".into()),
    }
}

fn record(result: &mut CaseEvaluation, key: &str, outcome: Outcome) -> Result<(), String> {
    // Preserve all provider costs even when the response or subsequent checks fail.
    result.cost = outcome.cost;
    let details = &mut result.score_details;
    details["candidate_cost_accounting"] = outcome.accounting;
    details["candidate_cost_accounting"]["recorded_cost"] = json!(result.cost);
    let actual = result.actual_output.insert(outcome.output?);
    let expected = &result.case_snapshot["expected_output"];
    let native = &result.case_snapshot["resolved_input"];
    details["checks"] = objective_checks::check_output(key, native, actual, expected);
    let (score, mut similarity) = scoring::structured_score(expected, actual);
    result.structured_score_percent = score;
    similarity["score_percent"] = json!(score);
    details["reference_similarity"] = similarity;
    if key == "memory_extraction" {
        details["memory_extraction"] = scoring::memory_extraction_metrics(expected, actual)
            .ok_or("Invalid memory extraction benchmark output")?;
    }
    details["candidate_status"] = json!("completed");
    details["judge_status"] = json!("pending");
    Ok(())
}

pub(super) async fn evaluate_claim(state: &AppState, run: &RunClaim) -> CaseEvaluation {
    let started = Instant::now();
    let snapshot = run.case_snapshot.clone().unwrap_or_default();
    let rubric = descriptor(&run.mechanism)
        .ok()
        .map(|d| &d["rubric"])
        .unwrap_or(&Value::Null);
    let id = snapshot["id"]
        .as_str()
        .and_then(|id| Uuid::parse_str(id).ok());
    let mut result = CaseEvaluation {
        case_id: id.unwrap_or_default(),
        case_snapshot: snapshot,
        score_details: json!({"score_version":rubric["version"],"evaluation_mode":"semantic_rubric",
            "reference_role":"non_normative_example","rubric":rubric,
            "candidate_cost_accounting":inference::empty_accounting()}),
        ..Default::default()
    };
    let evaluated = if id.is_none() {
        Err("A case is required for inference".to_owned())
    } else {
        evaluate(state, run, &mut result.score_details)
            .await
            .and_then(|outcome| record(&mut result, &run.mechanism, outcome))
    };
    if let Err(message) = evaluated {
        result.error = Some(
            message
                .chars()
                .filter(|&ch| ch != '\0')
                .take(4000)
                .collect(),
        );
        result.score_details["candidate_status"] = json!("failed");
    }
    result.duration = started.elapsed().as_secs_f64();
    result
}
