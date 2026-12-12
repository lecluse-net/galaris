//! Native closed choices share the same Work gate as preview. The model
//! binding was checked before entering this module, even for a fixed choice.
use super::{AppState, Outcome, RunClaim, inference, preview};
use crate::app::{
    dispatch::{DispatchChoices, DispatchSelection, Effort, Route},
    harness::decision::DecisionQuestions,
};
use serde_json::{Value, json};
use std::sync::LazyLock;

// Frozen WorkDispatchDecision schema and ChoiceQuestions from the Python
// dispatcher and Goal evaluator. Only available pairs are sent to a model.
static CONTRACT: LazyLock<Value> = LazyLock::new(|| {
    serde_json::from_str(include_str!("questions.json")).expect("Lab decision question contracts")
});

fn allowed(choices: &DispatchChoices) -> Result<DecisionQuestions, String> {
    let mut questions = CONTRACT["dispatcher"].clone();
    let criteria = questions["dispatch"]["criteria"]
        .as_object_mut()
        .ok_or("Missing dispatch questions")?;
    criteria.retain(|pair, _| {
        choices.choices().iter().any(|c| match (c.route, c.effort) {
            (Route::Exec, Effort::Standard) => pair == "EXEC:standard",
            (Route::Exec, Effort::High) => pair == "EXEC:high",
            (Route::Plan, Effort::High) => pair == "PLAN:high",
            _ => false,
        })
    });
    serde_json::from_value(questions).map_err(|_| "Invalid dispatch questions".to_owned())
}

fn normalized(choices: &DispatchChoices, raw: Value) -> Result<Value, String> {
    let decision = choices
        .resolve_model_output(raw)
        .map_err(|_| "Invalid Work routing decision")?;
    let mut output = json!(decision);
    output["reasoning"] = json!("");
    Ok(output)
}

fn native_decision(choices: &DispatchChoices, evidence: Value) -> Result<Value, String> {
    let answers = &evidence["answers"];
    let (route, effort) = answers["dispatch"]["choice"]
        .as_str()
        .and_then(|v| v.split_once(':'))
        .ok_or("Invalid dispatch choice")?;
    let mut output = normalized(
        choices,
        json!({"route":route,"effort":effort,
        "language":answers["language"]["choice"],"organization":answers["organization"]["choice"]}),
    )?;
    output["decision_inference"] = evidence;
    Ok(output)
}

fn fixed(output: Value) -> Outcome {
    Outcome {
        output: Ok(output),
        cost: 0.0,
        accounting: inference::empty_accounting(),
    }
}

fn incompatible(native: &Value) -> Value {
    let policy = &native["pipeline_policy"];
    let language = match native["data"]["language"]
        .as_str()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "fr" => "fr",
        "zh" => "zh",
        _ => "en",
    };
    let mut available = vec!["('EXEC', 'standard')"];
    if policy["uses_llm_calls"] == true
        && policy["execution_efforts"]
            .as_array()
            .is_some_and(|a| a.iter().any(|v| v == "high"))
    {
        available.push("('EXEC', 'high')");
    }
    if policy["use_planner"] == true {
        available.push("('PLAN', 'high')");
    }
    let choices = format!(
        "({}{})",
        available.join(", "),
        if available.len() == 1 { "," } else { "" }
    );
    let driver = native["driver_code"].as_str().unwrap_or("internal");
    let route = native["forced_route"].as_str().unwrap_or("auto");
    let effort = native["forced_effort"]
        .as_str()
        .or_else(|| native["effort"].as_str())
        .unwrap_or("auto");
    json!({"route":"EXEC","effort":"standard","language":language,"organization":"direct","clarification_questions":[],
        "reasoning":format!("Work constraints are incompatible with harness {driver}: route={route}, effort={effort}. Available choices: {choices}.")})
}

pub(super) async fn dispatcher(
    state: &AppState,
    run: &RunClaim,
    native: &Value,
    system: &str,
    prompt: &str,
    decision: bool,
) -> Result<Outcome, String> {
    let choices =
        match preview::dispatcher::selection(native).map_err(|_| "Invalid dispatch constraints")? {
            None => return Ok(fixed(incompatible(native))),
            Some(DispatchSelection::Deterministic { decision, .. }) => {
                let mut output = json!(decision);
                output["reasoning"] =
                    json!("Only one execution choice remains; no dispatcher inference is needed.");
                return Ok(fixed(output));
            }
            Some(DispatchSelection::Infer(set)) => set,
        };
    if decision {
        let mut outcome = inference::decision(state, run, system, prompt, allowed(&choices)?).await;
        outcome.output = outcome
            .output
            .and_then(|evidence| native_decision(&choices, evidence));
        return Ok(outcome);
    }
    let mut outcome =
        inference::structured_with(state, run, system, prompt, &CONTRACT["schema"], |value| {
            normalized(&choices, value)
        })
        .await;
    // A provider error on the chat path has a deterministic Work fallback.
    // Admission errors (including a changed binding) are not model decisions.
    if let Err(message) = &outcome.output
        && outcome.accounting["calls"].as_u64().unwrap_or_default() > 0
    {
        let mut output = json!(choices.fallback());
        output["reasoning"] = json!(format!(
            "Unexpected dispatcher error: {message}; falling back to EXEC."
        ));
        outcome.output = Ok(output);
    }
    Ok(outcome)
}

pub(super) async fn goal(
    state: &AppState,
    run: &RunClaim,
    system: &str,
    prompt: &str,
) -> Result<Outcome, String> {
    let questions: DecisionQuestions =
        serde_json::from_value(CONTRACT["goal"].clone()).map_err(|_| "Invalid Goal questions")?;
    let instruction = CONTRACT["goal_instructions"]
        .as_str()
        .ok_or("Missing Goal runtime instructions")?;
    let system = format!("{system}\n\n{instruction}");
    let mut outcome = inference::decision(state, run, &system, prompt, questions).await;
    outcome.output = outcome.output.and_then(|evidence| {
        match evidence["answers"]["action"]["choice"].as_str() {
            Some(action @ ("STOP" | "CONTINUE")) => Ok(json!({"action":action})),
            _ => Err("Invalid Goal decision".to_owned()),
        }
    });
    Ok(outcome)
}

#[test]
fn dispatcher_only_exposes_admissible_choices_and_preserves_native_evidence() {
    let input = json!({"pipeline_policy":{"execution_efforts":["standard","high"],"uses_llm_calls":true,"use_planner":true},
        "objective":"Synthetic request","forced_effort":"high","data":{}});
    let Some(DispatchSelection::Infer(choices)) = preview::dispatcher::selection(&input).unwrap()
    else {
        panic!("expected two choices")
    };
    let questions = allowed(&choices).unwrap();
    assert!(questions["dispatch"].allows("EXEC:high"));
    assert!(questions["dispatch"].allows("PLAN:high"));
    assert!(!questions["dispatch"].allows("EXEC:standard"));
    let evidence = json!({"answers":{"dispatch":{"choice":"PLAN:high"},"language":{"choice":"fr"},"organization":{"choice":"tracked"}}});
    let result = native_decision(&choices, evidence.clone()).unwrap();
    assert_eq!(result["route"], "PLAN");
    assert_eq!(result["organization"], "tracked");
    assert_eq!(result["decision_inference"], evidence);
    let result = normalized(&choices, json!({"route":"EXEC","language":"unknown"})).unwrap();
    assert_eq!(result["effort"], "high");
    assert_eq!(result["language"], "en");
}
