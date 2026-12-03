//! The bounded OpenRouter closed-choice protocol. No answer is executable.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub(super) const MODEL: &str = "typesafe/jev-1.13";
pub(super) const MAX_RESPONSE_BYTES: usize = 2_000_000;

pub type Questions = BTreeMap<String, ChoiceQuestion>;

#[derive(Clone, Debug)]
pub struct ChoiceQuestion {
    pub instructions: String,
    pub criteria: BTreeMap<String, String>,
}

#[derive(Clone, Debug)]
pub struct Request {
    pub prompt: String,
    pub system_prompt: String,
    pub questions: Questions,
}

impl Request {
    pub(super) fn body(&self) -> Option<Value> {
        if self.questions.is_empty()
            || self.system_prompt.contains('\0')
            || self.prompt.contains('\0')
            || self.questions.values().any(|question| {
                question.instructions.is_empty() || !(1..=255).contains(&question.criteria.len())
            })
        {
            return None;
        }
        let questions = self.questions.iter().map(|(key, question)| {
            (key.clone(), json!({
                "type":"choice", "instructions":question.instructions, "criteria":question.criteria,
            }))
        }).collect::<serde_json::Map<_, _>>();
        Some(json!({
            "model":MODEL,
            "state":format!("{}\n\n{}", self.system_prompt, self.prompt),
            "questions":questions,
        }))
    }

    pub(super) fn messages(&self) -> Value {
        json!([
            {"role":"system","content":self.system_prompt},
            {"role":"user","content":self.prompt},
        ])
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum ChoiceKind {
    #[default]
    Choice,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ChoiceAnswer {
    #[serde(rename = "type", default)]
    kind: ChoiceKind,
    pub choice: String,
    pub probabilities: Option<BTreeMap<String, f64>>,
    pub confidence: Option<f64>,
}

impl ChoiceAnswer {
    pub(super) fn selected(choice: String) -> Self {
        Self {
            kind: ChoiceKind::Choice,
            choice,
            probabilities: None,
            confidence: None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Decision {
    pub answers: BTreeMap<String, ChoiceAnswer>,
    pub model: String,
}

impl Decision {
    /// The provider-neutral projection; do not generate probabilities or
    /// silently turn a failed decision into a successful text fallback.
    pub fn projection(&self) -> Value {
        json!({
            "schema_version":"galaris.decision-result/v1",
            "answers":self.answers, "source":"specialized", "model":self.model,
            "fallback_reason":null,
        })
    }
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct Usage {
    pub(super) input_tokens: u32,
    pub(super) output_tokens: u32,
    pub(super) cost: Option<f64>,
}

#[derive(Deserialize, Serialize)]
pub(super) struct ProviderResponse {
    pub(super) model: String,
    pub(super) answers: BTreeMap<String, ChoiceAnswer>,
    #[serde(default)]
    pub(super) usage: Usage,
    pub(super) id: Option<String>,
}

fn probability(value: f64) -> bool {
    value.is_finite() && (0.0..=1.0).contains(&value)
}

fn ledger_string(value: &str) -> bool {
    !value.is_empty() && value.len() <= 300 && !value.contains('\0')
}

impl ProviderResponse {
    pub(super) fn read(body: &[u8]) -> Option<Self> {
        let value: Self = serde_json::from_slice(body).ok()?;
        if !ledger_string(&value.model)
            || value.id.as_deref().is_some_and(|id| !ledger_string(id))
            || value.usage.input_tokens > i32::MAX as u32
            || value.usage.output_tokens > i32::MAX as u32
            || u64::from(value.usage.input_tokens) + u64::from(value.usage.output_tokens)
                > i32::MAX as u64
            || value
                .usage
                .cost
                .is_some_and(|cost| !cost.is_finite() || cost < 0.0)
            || !value.answers.values().all(|answer| {
                answer.confidence.is_none_or(probability)
                    && answer.probabilities.as_ref().is_none_or(|probabilities| {
                        probabilities.values().copied().all(probability)
                    })
            })
        {
            return None;
        }
        Some(value)
    }

    pub(super) fn decision(&self, questions: &Questions) -> Option<Decision> {
        self.validate(questions).ok()
    }

    pub(super) fn validate(&self, questions: &Questions) -> Result<Decision, &'static str> {
        if !self.answers.keys().eq(questions.keys()) {
            return Err("Decision response questions do not match the request.");
        }
        for (key, answer) in &self.answers {
            let options = &questions[key].criteria;
            if !options.contains_key(&answer.choice) {
                return Err("Decision response selected an unavailable option.");
            }
            if answer.probabilities.as_ref().is_some_and(|probabilities| {
                !probabilities.keys().eq(options.keys())
                    || (probabilities.values().sum::<f64>() - 1.0).abs() > 0.02
            }) {
                return Err("Invalid decision probability distribution.");
            }
        }
        Ok(Decision {
            answers: self.answers.clone(),
            model: self.model.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request() -> Request {
        Request {
            system_prompt: "Choose only among supplied labels.".into(),
            prompt: "Describe the expected fruit.".into(),
            questions: BTreeMap::from([(
                "fruit".into(),
                ChoiceQuestion {
                    instructions: "One possible fruit.".into(),
                    criteria: BTreeMap::from([
                        ("apple".into(), "An apple".into()),
                        ("pear".into(), "A pear".into()),
                    ]),
                },
            )]),
        }
    }

    #[test]
    fn state_and_questions_keep_the_original_decision_envelope() {
        let request = request();
        let body = request.body().unwrap();
        assert_eq!(body.as_object().unwrap().len(), 3);
        assert_eq!(body["model"], MODEL);
        assert_eq!(
            body["state"],
            format!("{}\n\n{}", request.system_prompt, request.prompt)
        );
        assert_eq!(body["questions"]["fruit"]["type"], "choice");
        assert_eq!(body["questions"]["fruit"]["criteria"]["apple"], "An apple");
    }

    #[test]
    fn only_a_complete_closed_distribution_can_be_used_as_advice() {
        let request = request();
        let base = json!({
            "model":"typesafe/jev-1.13-certified", "answers":{"fruit":{"choice":"pear"}},
            "usage":{"input_tokens":42,"output_tokens":3,"cost":0.0002},
        });
        let good = ProviderResponse::read(base.to_string().as_bytes()).unwrap();
        let projected = good.decision(&request.questions).unwrap().projection();
        assert_eq!(projected["answers"]["fruit"]["type"], "choice");
        assert!(projected["answers"]["fruit"]["probabilities"].is_null());
        assert!(projected["answers"]["fruit"]["confidence"].is_null());
        assert_eq!(projected["model"], base["model"]);
        assert!(good.id.is_none());
        for probabilities in [
            json!({"apple":0.2,"pear":0.6}),
            json!({"pear":1.0}),
            json!({"apple":0.2,"plum":0.8}),
        ] {
            let mut candidate = base.clone();
            candidate["answers"]["fruit"]["probabilities"] = probabilities;
            let candidate = ProviderResponse::read(candidate.to_string().as_bytes()).unwrap();
            assert!(candidate.decision(&request.questions).is_none());
            assert_eq!(candidate.usage.cost, Some(0.0002));
        }
        let mut candidate = base.clone();
        candidate["answers"]["fruit"]["confidence"] = json!(1.01);
        assert!(ProviderResponse::read(candidate.to_string().as_bytes()).is_none());
        let mut candidate = base.clone();
        candidate["answers"]["fruit"]["choice"] = json!("plum");
        assert!(
            ProviderResponse::read(candidate.to_string().as_bytes())
                .unwrap()
                .decision(&request.questions)
                .is_none()
        );
        let mut candidate = base;
        candidate["answers"]["other"] = json!({"choice":"apple"});
        assert!(
            ProviderResponse::read(candidate.to_string().as_bytes())
                .unwrap()
                .decision(&request.questions)
                .is_none()
        );
    }
}
