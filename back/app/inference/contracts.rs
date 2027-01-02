use std::{error::Error, fmt};

use futures_util::stream::BoxStream;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use uuid::Uuid;

use super::{decision::DecisionQuestions, structured_output::StructuredOutputSpec};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum InferenceOrigin {
    #[default]
    Standalone,
    Conversation {
        round_id: Uuid,
    },
    Deep {
        session_id: Uuid,
        submission_id: Uuid,
    },
    // Frozen v1 run requests can predate the Work rename. Only the reader is compatible.
    #[serde(alias = "task")]
    Work {
        #[serde(alias = "task_id")]
        work_id: Uuid,
        attempt_id: Uuid,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct InferenceRequest {
    pub run_id: Uuid,
    pub llm_id: i32,
    #[serde(default)]
    pub origin: InferenceOrigin,
    pub prompt: String,
    #[serde(default)]
    pub system_prompt: String,
    #[serde(default)]
    pub history: Vec<PromptMessage>,
    #[serde(default)]
    pub parameters: ModelParameters,
    #[serde(default)]
    pub output: Output,
    pub purpose: String,
    pub deadline_seconds: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PromptRole {
    User,
    Assistant,
    /// A client supplied the entire conversation, ending with an assistant turn.
    AssistantPrefill,
    OutputRetryAssistant,
    OutputRetryFeedback,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PromptMessage {
    pub role: PromptRole,
    pub content: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct ModelParameters {
    pub temperature: Option<f64>,
    pub max_output_tokens: Option<u64>,
    pub top_p: Option<f64>,
    #[serde(flatten)]
    pub additional: Map<String, Value>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum Output {
    #[default]
    Text,
    Json {
        name: String,
        schema: Value,
    },
    ToolJson {
        name: String,
        schema: Value,
    },
    Registered {
        spec: StructuredOutputSpec,
    },
    Decision {
        questions: DecisionQuestions,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum MessageType {
    Text,
    Audio,
    Image,
    Video,
    Tool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum StreamMode {
    #[default]
    Delta,
    Snapshot,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum UsageQuality {
    #[default]
    Unknown,
    Partial,
    Estimated,
    Exact,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub reasoning_tokens: u64,
    pub requests: u64,
    pub tool_calls: u64,
    pub cost: f64,
    pub token_quality: UsageQuality,
    pub cost_quality: UsageQuality,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct AIMessage {
    #[serde(rename = "type")]
    pub message_type: MessageType,
    pub content: String,
    pub tool_name: Option<String>,
    pub tool_arguments: Option<Map<String, Value>>,
    pub tool_result: Option<Map<String, Value>>,
    pub tool_call_external_id: Option<String>,
    #[serde(default)]
    pub execution_time: f64,
    #[serde(default)]
    pub cost: f64,
    #[serde(default = "success")]
    pub success: bool,
    pub usage: Option<Usage>,
    pub stream_id: Option<String>,
    #[serde(default)]
    pub stream_mode: StreamMode,
    pub stream_complete: Option<bool>,
}

impl AIMessage {
    pub fn text(content: String, stream_id: impl Into<String>) -> Self {
        Self {
            message_type: MessageType::Text,
            content,
            tool_name: None,
            tool_arguments: None,
            tool_result: None,
            tool_call_external_id: None,
            execution_time: 0.0,
            cost: 0.0,
            success: true,
            usage: None,
            stream_id: Some(stream_id.into()),
            stream_mode: StreamMode::Delta,
            stream_complete: None,
        }
    }

    pub fn thinking(content: String, stream_id: impl Into<String>) -> Self {
        Self {
            message_type: MessageType::Tool,
            tool_name: Some("thinking".into()),
            ..Self::text(content, stream_id)
        }
    }

    pub fn visible(&self) -> bool {
        !self.content.trim().is_empty()
            || self
                .tool_arguments
                .as_ref()
                .is_some_and(|args| !args.is_empty() || (
                    self.message_type == MessageType::Tool
                    && self.tool_name.as_ref().is_some_and(|value| !value.trim().is_empty())
                    && self.tool_call_external_id.as_ref().is_some_and(|value| !value.trim().is_empty())
                ))
    }
}

fn success() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct AIResult {
    pub prompt: String,
    #[serde(default)]
    pub system_prompt: String,
    #[serde(default)]
    pub messages: Vec<AIMessage>,
    #[serde(default)]
    pub execution_time: f64,
    #[serde(default)]
    pub result: String,
    pub structured_output: Option<Value>,
    #[serde(default)]
    pub cost: f64,
    #[serde(default)]
    pub usage: Usage,
    #[serde(default)]
    pub tools_used: Vec<String>,
    #[serde(default)]
    pub metadata: Map<String, Value>,
    #[serde(default = "success")]
    pub success: bool,
}

impl AIResult {
    pub fn new(request: &InferenceRequest) -> Self {
        Self::from_prompts(request.prompt.clone(), request.system_prompt.clone())
    }

    pub(crate) fn from_prompts(prompt: String, system_prompt: String) -> Self {
        Self {
            prompt,
            system_prompt,
            messages: Vec::new(),
            execution_time: 0.0,
            result: String::new(),
            structured_output: None,
            cost: 0.0,
            usage: Usage::default(),
            tools_used: Vec::new(),
            metadata: Map::new(),
            success: true,
        }
    }

    pub fn fail(&mut self, error: InferenceError) {
        self.success = false;
        self.result.clear();
        self.structured_output = None;
        self.metadata.insert("error_code".into(), Value::String(error.code().into()));
        self.metadata
            .insert("error".into(), Value::String(error.to_string()));
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum AgentEvent {
    Message { message: AIMessage },
    Result { result: Box<AIResult> },
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Completion {
    pub text: String,
    pub structured_output: Option<Value>,
    pub usage: Usage,
    pub finish_reason: Option<String>,
    /// Opaque assistant reply supplied by the physical driver for a tool retry.
    pub output_retry_assistant: Option<String>,
}

pub(crate) enum DriverEvent {
    Message(AIMessage),
    Completed(Completion),
}

pub(crate) type DriverStream = BoxStream<'static, Result<DriverEvent, InferenceError>>;
pub(crate) type AgentStream = BoxStream<'static, AgentEvent>;

pub(crate) trait InferenceDriver: Send + Sync {
    /// Yield one completion once the provider's final outcome is known, then end the adapter stream.
    /// The facade rejects late events and bounds the wait for the adapter to close.
    fn stream(&self, request: InferenceRequest) -> DriverStream;
}

/// A required profile setting, distinct from an inaccessible model or provider.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ModelSetting {
    Profile,
    Low,
    Standard,
    High,
}

impl ModelSetting {
    pub(crate) fn messages(self) -> [&'static str; 3] {
        match self {
            Self::Profile => [
                "This agent has no active model profile. Select one under Providers & models → Models in use.",
                "Aucun profil de modèles n’est actif pour cet agent. Sélectionnez un profil dans Fournisseurs & modèles → Modèles utilisés.",
                "此智能体没有可用的模型配置方案。请前往“服务商与模型 → 使用的模型”选择配置方案。",
            ],
            Self::Low => [
                "This agent has no usable Low text model. In Providers & models → Models in use, select a Low text model in the agent’s profile.",
                "Le profil de cet agent n’a aucun modèle utilisable pour « Texte low ». Dans Fournisseurs & modèles → Modèles utilisés, ouvrez ce profil et choisissez un modèle pour cet usage.",
                "此智能体没有可用的“低成本文本”模型。请前往“服务商与模型 → 使用的模型”，在此智能体的配置方案中选择“低成本文本”模型。",
            ],
            Self::Standard => [
                "This request needs a Standard text model. In Providers & models → Models in use, select a Standard text model in the agent’s profile.",
                "Cette demande nécessite un modèle « Texte standard ». Dans Fournisseurs & modèles → Modèles utilisés, choisissez un modèle pour cet usage dans le profil de l’agent.",
                "此请求需要“标准文本”模型。请前往“服务商与模型 → 使用的模型”，在此智能体的配置方案中选择“标准文本”模型。",
            ],
            Self::High => [
                "This request needs a High text model. In Providers & models → Models in use, select a High text model in the agent’s profile.",
                "Cette demande nécessite un modèle « Texte high ». Dans Fournisseurs & modèles → Modèles utilisés, choisissez un modèle pour cet usage dans le profil de l’agent.",
                "此请求需要“高性能文本”模型。请前往“服务商与模型 → 使用的模型”，在此智能体的配置方案中选择“高性能文本”模型。",
            ],
        }
    }

    pub(crate) fn message(self, language: &str) -> &'static str {
        let [en, fr, zh] = self.messages();
        match language {
            "fr" => fr,
            "zh" => zh,
            _ => en,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InferenceError {
    InvalidRequest(&'static str),
    Forbidden,
    ConnectionDenied,
    ModelNotFound,
    MissingModel(ModelSetting),
    Unavailable(&'static str),
    Provider(&'static str),
    Protocol(&'static str),
    InvalidOutput(&'static str),
    Cancelled,
    Deadline,
    BudgetExhausted,
    RequestLimit(u64),
    OutputRetriesExhausted(u64),
    Storage,
}

impl From<galaris_app_inference::error::WireError> for InferenceError {
    fn from(error: galaris_app_inference::error::WireError) -> Self {
        use galaris_app_inference::error::WireError;
        match error {
            WireError::InvalidRequest(detail) => Self::InvalidRequest(detail),
            WireError::Unavailable(detail) => Self::Unavailable(detail),
            WireError::Provider(detail) => Self::Provider(detail),
            WireError::Protocol(detail) => Self::Protocol(detail),
            WireError::Forbidden => Self::Forbidden,
        }
    }
}

impl From<crate::app::agent::directory::DirectoryError> for InferenceError {
    fn from(error: crate::app::agent::directory::DirectoryError) -> Self {
        use crate::app::agent::directory::DirectoryError;
        match error {
            DirectoryError::InvalidRequest(detail) => Self::InvalidRequest(detail),
            DirectoryError::Unavailable(detail) => Self::Unavailable(detail),
            DirectoryError::Forbidden => Self::Forbidden,
            DirectoryError::Storage => Self::Storage,
        }
    }
}

impl fmt::Display for InferenceError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let detail = match *self {
            Self::InvalidRequest(detail)
            | Self::Unavailable(detail)
            | Self::Provider(detail)
            | Self::Protocol(detail)
            | Self::InvalidOutput(detail) => detail,
            Self::Forbidden => "This inference is not authorized.",
            Self::ConnectionDenied => {
                "This inference cannot use the configured model connection."
            }
            Self::ModelNotFound => "The requested model was not found.",
            Self::MissingModel(setting) => setting.message("en"),
            Self::Cancelled => "The inference was cancelled.",
            Self::Deadline => "The inference deadline expired.",
            Self::BudgetExhausted => "The available inference budget is exhausted.",
            Self::RequestLimit(limit) => {
                return write!(
                    formatter,
                    "The next request would exceed the request_limit of {limit}."
                );
            }
            Self::OutputRetriesExhausted(limit) => {
                return write!(formatter, "Exceeded maximum output retries ({limit})");
            }
            Self::Storage => "The inference journal is unavailable.",
        };
        formatter.write_str(detail)
    }
}

impl Error for InferenceError {}

impl InferenceError {
    /// Stable projection for consumers. Provider diagnostics stay private.
    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::InvalidRequest(_) => "invalid_request",
            Self::Forbidden | Self::ConnectionDenied => "forbidden",
            Self::ModelNotFound | Self::MissingModel(_) => "model_not_found",
            Self::Unavailable(_) => "unavailable",
            Self::Provider(_) => "provider",
            Self::Protocol(_) => "protocol",
            Self::InvalidOutput(_) => "invalid_output",
            Self::Cancelled => "outcome_unknown",
            Self::Deadline => "deadline",
            Self::BudgetExhausted => "budget_exhausted",
            Self::RequestLimit(_) => "request_limit",
            Self::OutputRetriesExhausted(_) => "output_retries_exhausted",
            Self::Storage => "storage",
        }
    }
}

#[cfg(test)]
#[path = "tests/contracts/mod.rs"]
mod tests;

// A physical call can be independent or belong to an agent attempt.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub(crate) struct AgentAttempt {
    pub call_id: Uuid,
    pub attempt_id: Uuid,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(tag = "level", rename_all = "snake_case")]
pub(crate) enum Producer {
    AgentCall(AgentAttempt),
    LlmCall {
        call_id: Uuid,
        #[serde(skip_serializing_if = "Option::is_none")]
        parent: Option<AgentAttempt>,
    },
}
