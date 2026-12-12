//! Work dispatch's closed-choice questions and projection, distinct from Goal judgement.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use crate::app::dispatch::{DispatchChoice, DispatchDecision, Effort, Language, Organization, Route};
use crate::app::harness::{
    contracts::InferenceError,
    decision::{DecisionQuestions, DecisionResult},
};

fn code(choice: DispatchChoice) -> Option<&'static str> {
    match (choice.route, choice.effort) {
        (Route::Exec, Effort::Standard) => Some("EXEC:standard"),
        (Route::Exec, Effort::High) => Some("EXEC:high"),
        (Route::Plan, Effort::High) => Some("PLAN:high"),
        _ => None,
    }
}

pub(super) fn questions(choices: &[DispatchChoice]) -> Result<DecisionQuestions, InferenceError> {
    let mut routes = BTreeMap::new();
    for choice in choices {
        let name = code(*choice).ok_or(InferenceError::Forbidden)?;
        routes.insert(name, match choice.route {
            Route::Plan => "Several independent substantial outputs need separate execution, verification, or recovery. A shared goal or ordered checklist alone does not make them one output.",
            Route::Exec if choice.effort == Effort::High => "One coherent demanding output whose diagnosis, synthesis, or decisions are tightly coupled.",
            Route::Exec => "A bounded direct operation or small known batch that requires no independent coordination.",
            Route::End => return Err(InferenceError::Forbidden),
        });
    }
    serde_json::from_value(json!({
        "dispatch":{"instructions":"Select the permitted Work route and effort.","criteria":routes},
        "language":{"instructions":"Choose the language matching the Work request.",
                    "criteria":{"en":"English","fr":"French","zh":"Chinese"}},
        "organization":{"instructions":"Choose execution bookkeeping independently of route and effort. Tracked does not replace a plan for independent outputs.",
                        "criteria":{"direct":"Bounded work with straightforward checks.",
                                    "tracked":"A mission needing durable milestones and recovery.",
                                    "clarify":"Missing intent leaves materially different possible scopes."}}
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
        .find(|choice| code(*choice) == Some(route))?;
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
