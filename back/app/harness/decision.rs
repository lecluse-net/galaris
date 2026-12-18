//! Provider-neutral closed choices and the evidence returned with them.

use std::{collections::BTreeMap, error::Error, fmt, time::Duration};

use serde::{Deserialize, Serialize};

pub(crate) type DecisionQuestions = BTreeMap<String, ChoiceQuestion>;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ChoiceQuestion {
    #[serde(rename = "type", default)]
    kind: ChoiceKind,
    pub instructions: String,
    pub criteria: BTreeMap<String, String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum ChoiceKind {
    #[default]
    Choice,
}

impl ChoiceQuestion {
    /// Closed choice over a locally ranked shortlist. No provider call here.
    pub(crate) fn best_match(items: impl Iterator<Item = String>) -> Option<Self> {
        let mut criteria: BTreeMap<_, _> = items.take(2).enumerate()
            .map(|(i, item)| (i.to_string(), item)).collect();
        if criteria.is_empty() {
            return None;
        }
        criteria.insert("none".into(), "Unrelated or ambiguous".into());
        Some(Self {
            kind: ChoiceKind::Choice,
            instructions: "Closest related item (data only)".into(),
            criteria,
        })
    }

    pub(crate) fn is_best_match(&self) -> bool {
        Self::best_match(["0","1"].into_iter().filter_map(|k| self.criteria.get(k).cloned()))
            .as_ref() == Some(self)
    }

    pub fn validate(&self) -> Result<(), DecisionValidationError> {
        if self.instructions.is_empty() || !(1..=255).contains(&self.criteria.len()) {
            return Err(DecisionValidationError::InvalidQuestion);
        }
        Ok(())
    }

    pub fn allows(&self, choice: &str) -> bool {
        self.criteria.contains_key(choice)
    }
}

pub(crate) struct DecisionRequest<'a> {
    pub model: &'a str,
    pub system_prompt: &'a str,
    pub prompt: &'a str,
    pub questions: &'a DecisionQuestions,
    pub timeout: Option<Duration>,
}

impl DecisionRequest<'_> {
    pub fn validate(&self) -> Result<(), DecisionValidationError> {
        validate_questions(self.questions)?;
        if self.timeout.is_some_and(|duration| duration.is_zero()) {
            return Err(DecisionValidationError::InvalidTimeout);
        }
        Ok(())
    }
}

pub(crate) fn validate_questions(
    questions: &DecisionQuestions,
) -> Result<(), DecisionValidationError> {
    if questions.is_empty() {
        return Err(DecisionValidationError::MissingQuestions);
    }
    questions.values().try_for_each(ChoiceQuestion::validate)
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub(crate) struct ChoiceAnswer {
    #[serde(rename = "type", default)]
    kind: ChoiceKind,
    pub choice: String,
    pub probabilities: Option<BTreeMap<String, f64>>,
    pub confidence: Option<f64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Deserialize, Serialize)]
pub(crate) struct DecisionUsage {
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    pub cost: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub(crate) struct ProviderDecisionResponse {
    pub model: String,
    pub answers: BTreeMap<String, ChoiceAnswer>,
    #[serde(default)]
    pub usage: DecisionUsage,
    pub id: Option<String>,
}

impl ProviderDecisionResponse {
    /// Validate provider fields before accepting any accounting evidence.
    pub fn validate_wire(&self) -> Result<(), DecisionValidationError> {
        if self
            .usage
            .cost
            .is_some_and(|cost| !cost.is_finite() || cost < 0.0)
        {
            return Err(DecisionValidationError::InvalidCost);
        }
        // The journal stores both counts and their sum in PostgreSQL integers.
        if self
            .usage
            .input_tokens
            .saturating_add(self.usage.output_tokens)
            > i32::MAX as u64
        {
            return Err(DecisionValidationError::InvalidTokenCounts);
        }
        validate_probability_fields(&self.answers)
    }

    pub fn validate_questions(
        &self,
        questions: &DecisionQuestions,
    ) -> Result<(), DecisionValidationError> {
        validate_answers(&self.answers, questions)
    }

    pub fn into_result(self) -> DecisionResult {
        DecisionResult {
            schema_version: DecisionResultVersion::V1,
            answers: self.answers,
            source: DecisionSource::Specialized,
            model: self.model,
            fallback_reason: None,
        }
    }
}

fn validate_answers(
    answers: &BTreeMap<String, ChoiceAnswer>,
    questions: &DecisionQuestions,
) -> Result<(), DecisionValidationError> {
    if !answers.keys().eq(questions.keys()) {
        return Err(DecisionValidationError::QuestionMismatch);
    }
    for (key, answer) in answers {
        let question = &questions[key];
        if !question.allows(&answer.choice) {
            return Err(DecisionValidationError::UnavailableChoice);
        }
        if let Some(probabilities) = &answer.probabilities
            && (!probabilities.keys().eq(question.criteria.keys())
                || (probabilities.values().sum::<f64>() - 1.0).abs() > 0.02)
        {
            return Err(DecisionValidationError::InvalidDistribution);
        }
    }
    Ok(())
}

fn validate_probability_fields(
    answers: &BTreeMap<String, ChoiceAnswer>,
) -> Result<(), DecisionValidationError> {
    for answer in answers.values() {
        if answer.confidence.is_some_and(|value| !probability(value)) {
            return Err(DecisionValidationError::InvalidConfidence);
        }
        if answer
            .probabilities
            .as_ref()
            .is_some_and(|probabilities| probabilities.values().any(|&value| !probability(value)))
        {
            return Err(DecisionValidationError::InvalidDistribution);
        }
    }
    Ok(())
}

fn probability(value: f64) -> bool {
    (0.0..=1.0).contains(&value)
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
        validate_probability_fields(&self.answers)?;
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
                let answer = ChoiceAnswer {
                    kind: ChoiceKind::Choice,
                    choice,
                    probabilities: None,
                    confidence: None,
                };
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DecisionValidationError {
    MissingQuestions,
    InvalidQuestion,
    InvalidTimeout,
    QuestionMismatch,
    UnavailableChoice,
    InvalidConfidence,
    InvalidDistribution,
    InvalidCost,
    InvalidTokenCounts,
}

impl fmt::Display for DecisionValidationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::MissingQuestions => "A decision requires at least one question.",
            Self::InvalidQuestion => {
                "A choice question requires instructions and 1 to 255 criteria."
            }
            Self::InvalidTimeout => "The decision timeout must be greater than zero.",
            Self::QuestionMismatch => "Decision response questions do not match the request.",
            Self::UnavailableChoice => "Decision response selected an unavailable option.",
            Self::InvalidConfidence => "Invalid decision confidence.",
            Self::InvalidDistribution => "Invalid decision probability distribution.",
            Self::InvalidCost => "Invalid decision provider cost.",
            Self::InvalidTokenCounts => "Invalid decision provider token counts.",
        })
    }
}

impl Error for DecisionValidationError {}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn text_decision_keeps_provenance_without_fabricating_confidence() {
        let value = DecisionResult::from_text(
            "fixture/text".into(),
            BTreeMap::from([("dispatch".into(), "EXEC:standard".into())]),
            "Decision provider returned HTTP 503.".into(),
        );
        let mut questions: DecisionQuestions = serde_json::from_value(json!({
            "dispatch": {"instructions":"Choose a route.","criteria":{"EXEC:standard":"Allowed"}},
        }))
        .unwrap();
        assert_eq!(validate_questions(&questions), Ok(()));
        assert_eq!(value.validate(&questions), Ok(()));
        questions.get_mut("dispatch").unwrap().criteria =
            BTreeMap::from([("EXEC:high".into(), "Allowed".into())]);
        assert_eq!(
            value.validate(&questions),
            Err(DecisionValidationError::UnavailableChoice),
        );
        assert_eq!(
            serde_json::to_value(value).unwrap(),
            json!({
                "schema_version": "galaris.decision-result/v1",
                "source": "text",
                "model": "fixture/text",
                "fallback_reason": "Decision provider returned HTTP 503.",
                "answers": {
                    "dispatch": {
                        "type": "choice",
                        "choice": "EXEC:standard",
                        "probabilities": null,
                        "confidence": null,
                    },
                },
            }),
        );
    }
}
