//! Work dispatch's closed-choice questions and projection, distinct from Goal judgement.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use crate::app::dispatch::{DispatchChoice, DispatchDecision, Effort, Language, Organization, Route};
use crate::app::harness::{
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
        routes.insert(name, match choice.route {
            Route::Plan => "Several independent substantial outputs need separate execution, verification, or recovery. A shared goal or ordered checklist alone does not make them one output.",
            Route::Exec if choice.effort == Effort::High => "One coherent demanding output whose diagnosis, synthesis, or decisions are tightly coupled.",
            Route::Exec => "A bounded direct operation or small known batch that requires no independent coordination.",
            Route::End => return Err(InferenceError::Forbidden),
        });
    }
    let mut questions: DecisionQuestions = serde_json::from_value(json!({
        "dispatch":{"instructions":"Select the permitted Work route and effort.","criteria":routes},
        "language":{"instructions":"Choose the language matching the Work request.",
                    "criteria":{"en":"English","fr":"French","zh":"Chinese"}},
        "organization":{"instructions":"Choose execution bookkeeping independently of route and effort. Tracked does not replace a plan for independent outputs.",
                        "criteria":{"direct":"Bounded work with straightforward checks.",
                                    "tracked":"A mission needing durable milestones and recovery.",
                                    "clarify":"Missing intent leaves materially different possible scopes."}}
    })).map_err(|_| InferenceError::Storage)?;
    // Only a linked Chat can deliver the stock question, once per Work.
    if !can_clarify {
        let organization = questions.get_mut("organization").ok_or(InferenceError::Storage)?;
        organization.criteria.remove("clarify");
    }
    Ok(questions)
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
