//! Work dispatch's closed-choice questions and projection, distinct from Goal judgement.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use crate::app::dispatch::{DispatchChoice, DispatchDecision, Language, Organization};
use crate::app::inference::{
    contracts::InferenceError,
    decision::{DecisionQuestions, DecisionResult},
};

pub(super) fn questions(
    choices: &[DispatchChoice],
    can_clarify: bool,
) -> Result<DecisionQuestions, InferenceError> {
    let mut routes = BTreeMap::new();
    for choice in choices {
        let name = choice.work_code().ok_or(InferenceError::Forbidden)?;
        routes.insert(name, name);
    }
    let mut organization = json!({"direct":"direct","tracked":"tracked"});
    if can_clarify {
        organization["clarify"] = json!("Ask the requester about scope or depth");
    }
    serde_json::from_value(json!({
        "dispatch":{"instructions":"Work route and effort","criteria":routes},
        "language":{"instructions":"Request language",
                    "criteria":{"en":"English","fr":"French","zh":"Chinese"}},
        "organization":{"instructions":"Work organization",
                        "criteria":organization}
    })).map_err(|_| InferenceError::Storage)
}

pub(super) fn decode(
    output: Value,
    questions: &DecisionQuestions,
    choices: &[DispatchChoice],
) -> Option<DispatchDecision> {
    let result: DecisionResult = serde_json::from_value(output).ok()?;
    result.validate(questions).ok()?;
    let route = result.answers.get("dispatch")?.choice.as_str();
    let choice = choices
        .iter()
        .copied()
        .find(|choice| choice.work_code() == Some(route))?;
    let language = match result.answers.get("language")?.choice.as_str() {
        "en" => Language::En,
        "fr" => Language::Fr,
        "zh" => Language::Zh,
        _ => return None,
    };
    let organization = match result.answers.get("organization")?.choice.as_str() {
        "direct" => Organization::Direct,
        "tracked" => Organization::Tracked,
        "clarify" => Organization::Clarify,
        _ => return None,
    };
    Some(DispatchDecision {
        choice,
        language,
        organization,
        clarification_questions: Vec::new(),
    })
}
