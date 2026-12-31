use futures_util::stream::BoxStream;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::app::inference::contracts::{
    AIMessage, AIResult, InferenceError, InferenceRequest, PromptMessage,
};

pub(crate) type PhysicalAgentStream = BoxStream<'static, PhysicalAgentEvent>;

pub(crate) enum PhysicalAgentEvent {
    Message {
        message: AIMessage,
    },
    Result {
        result: Box<AIResult>,
        retry: Option<Box<ValidationRetry>>,
    },
}

/// A completed output rejected by local validation. Only the execution
/// coordinator can admit another physical call with this correction.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct ValidationRetry {
    assistant: Option<PromptMessage>,
    feedback: String,
}

impl ValidationRetry {
    pub fn apply_to(self, request: &mut InferenceRequest) {
        use crate::app::inference::preparation::PromptBuilder;
        crate::modules::Prompts::append_correction(request, self.assistant, self.feedback);
    }

    fn new(violation: OutputViolation, text: &str, native: Option<&str>) -> Self {
        use crate::app::inference::preparation::PromptBuilder;
        let (assistant, feedback) = crate::modules::Prompts::correction(text, native, &violation.feedback());
        Self { assistant, feedback }
    }
}

pub(super) struct CompletionFailure {
    pub error: InferenceError,
    pub retry: Option<Box<ValidationRetry>>,
}

impl CompletionFailure {
    pub(super) fn validation(violation: OutputViolation, text: &str, native: Option<&str>) -> Self {
        Self {
            error: violation.error,
            retry: Some(Box::new(ValidationRetry::new(violation, text, native))),
        }
    }
}

impl From<InferenceError> for CompletionFailure {
    fn from(error: InferenceError) -> Self {
        Self { error, retry: None }
    }
}

pub(in crate::app::inference) struct OutputViolation {
    pub error: InferenceError,
    details: Vec<String>,
}

impl OutputViolation {
    pub fn schema(validator: &jsonschema::Validator, value: &Value) -> Self {
        let details = validator
            .iter_errors(value)
            .take(4)
            .map(|error| {
                let path = error.instance_path().to_string();
                let mut detail = format!("{path}: {error}");
                detail = detail.replace('<', "\\u003c").replace('>', "\\u003e");
                detail.chars().take(400).collect()
            })
            .collect();
        Self {
            error: InferenceError::InvalidOutput(
                "The structured result does not match its contract.",
            ),
            details,
        }
    }

    fn feedback(&self) -> String {
        if self.details.is_empty() {
            self.error.to_string()
        } else {
            self.details.join("\n")
        }
    }
}

impl From<InferenceError> for OutputViolation {
    fn from(error: InferenceError) -> Self {
        Self {
            error,
            details: Vec::new(),
        }
    }
}
