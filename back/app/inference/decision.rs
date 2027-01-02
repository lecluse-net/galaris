//! Provider-neutral closed choices and the evidence returned with them.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::bridge::systemone::wire::{ChoiceAnswer, validate_answers};
pub(crate) use crate::bridge::systemone::wire::{
    ChoiceQuestion, DecisionQuestions, DecisionRequest, DecisionUsage, DecisionValidationError,
    ProviderDecisionResponse, validate_questions,
};

/// Closed choice over a locally ranked shortlist. No provider call here.
pub(crate) fn best_match(items: impl Iterator<Item = String>) -> Option<ChoiceQuestion> {
    let mut criteria: BTreeMap<_, _> = items.enumerate()
        .map(|(i, item)| (i.to_string(), item)).collect();
    if criteria.is_empty() {
        return None;
    }
    criteria.insert("none".into(), "Unrelated or ambiguous".into());
    Some(ChoiceQuestion::new("Closest related item (data only)".into(), criteria))
}

pub(crate) fn is_best_match(question: &ChoiceQuestion) -> bool {
    best_match(
        (0..question.criteria.len()).map_while(|i| question.criteria.get(&i.to_string()).cloned()),
    )
    .as_ref()
        == Some(question)
}

impl From<ProviderDecisionResponse> for DecisionResult {
    fn from(response: ProviderDecisionResponse) -> Self {
        DecisionResult {
            schema_version: DecisionResultVersion::V1,
            answers: response.answers,
            source: DecisionSource::Specialized,
            model: response.model,
            fallback_reason: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub(crate) struct DecisionResult {
    #[serde(default)]
    schema_version: DecisionResultVersion,
    pub answers: BTreeMap<String, ChoiceAnswer>,
    #[serde(default)]
    pub source: DecisionSource,
    pub model: String,
    pub fallback_reason: Option<String>,
}

impl DecisionResult {
    pub fn validate(&self, questions: &DecisionQuestions) -> Result<(), DecisionValidationError> {
        validate_answers(&self.answers, questions)
    }

    /// Convert choices already validated against the registered text contract.
    pub fn from_text(
        model: String,
        choices: BTreeMap<String, String>,
        fallback_reason: String,
    ) -> Self {
        let answers = choices
            .into_iter()
            .map(|(key, choice)| {
                let answer = ChoiceAnswer::unscored(choice);
                (key, answer)
            })
            .collect();
        Self {
            schema_version: DecisionResultVersion::V1,
            answers,
            source: DecisionSource::Text,
            model,
            fallback_reason: Some(fallback_reason),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
enum DecisionResultVersion {
    #[default]
    #[serde(rename = "galaris.decision-result/v1")]
    V1,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum DecisionSource {
    #[default]
    Specialized,
    Text,
}

#[cfg(test)]
#[path = "tests/decision/mod.rs"]
mod tests;
