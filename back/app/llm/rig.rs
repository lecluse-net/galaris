//! Rig Core transports one already authorized physical model call.

use std::sync::{Arc, OnceLock};

use futures_util::{StreamExt, stream};
use rig_core::{
    DynModel,
    catalog::Sampling,
    completion::{
        CheckError, CompletionRequest, CompletionResponse, Effort, FinishReason, OnUnsupported,
        Reasoning, ToolDefinition,
    },
    driver::Model,
    error::ProviderError,
    message::{AssistantContent, ToolChoice, ToolName},
    operation::Completion as RigCompletion,
    providers::{
        anthropic::{AnthropicConfig, wire::ToolInputStreaming},
        chatgpt,
        ollama::OllamaConfig,
        openai::{OpenAIConfig, responses_api::wire::Responses, wire},
        xai,
    },
    streaming::{CompletionStream, Item, PartKind, StreamEvent},
};
use rig_reqwest::ReqwestClient;
use serde_json::Value;
use url::Url;
use uuid::Uuid;

use crate::app::harness::contracts::{
    AIMessage, Completion, DriverEvent, DriverStream, InferenceDriver, InferenceError,
    InferenceOrigin, InferenceRequest, MessageType, Output, PromptRole, StreamMode, Usage, UsageQuality,
};
use crate::app::harness::inference::InferenceFacade;
use crate::bridge::openai::codex::{CodexSession, is_pinned_endpoint};
use crate::bridge::{
    cerebras, cohere, deepseek, fireworks, groq, mistral, nvidia, perplexity, together,
};

#[cfg(test)]
#[path = "tests/support/rig/codex_test_endpoint.rs"]
pub(crate) mod codex_test_endpoint;
mod compact_wire;
mod compatible;
mod generation_capacity;
mod image;
mod native_tools;
mod partial_usage;
pub(crate) use native_tools::ToolTurn;
mod physical_call;
mod responses_transport;
mod retry_history;
#[cfg(test)]
#[path = "tests/support/rig/scripted.rs"]
pub(crate) mod scripted;
mod structured_tools;
mod tool_name;

pub(super) use compact_wire::valid_compaction_item;
pub(crate) use image::RigMedia;
use physical_call::PhysicalEvidence;
pub(crate) use physical_call::PhysicalRigCall;
use structured_tools::{needs_relaxed_tool, project_openai_schema};

const CUSTOM: wire::Dialect = wire::Dialect::gateway("openai-compatible", "", "OPENAI_API_KEY");
const GEMINI: wire::Dialect = wire::Dialect::gateway("gemini", "", "GEMINI_API_KEY");
const MAMMOUTH: wire::Dialect = wire::Dialect::gateway("mammouth", "", "MAMMOUTH_API_KEY");
const NVIDIA: wire::Dialect = wire::Dialect::gateway("nvidia", "", "NVIDIA_API_KEY");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RigProtocol {
    Anthropic,
    OpenAiChat,
    OpenAiResponses,
    Codex {
        priority: bool,
    },
    Ollama,
    Compatible {
        dialect: &'static wire::Dialect,
        responses: bool,
    },
}

/// Interpret an effort only after selecting the configured provider and model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RawReasoningPolicy {
    Strict,
    GroqDefaultAlias,
    Omit,
}

impl RigProtocol {
    pub(crate) fn for_provider(
        provider_type: &str,
        catalog_code: Option<&str>,
    ) -> Result<Self, InferenceError> {
        if provider_type == "ollama" || catalog_code == Some("ollama") {
            return Ok(Self::Ollama);
        }
        if provider_type == "openai_chatgpt" || catalog_code == Some("openai-chatgpt") {
            return Err(InferenceError::Unavailable(
                "The provider requires a managed OAuth transport",
            ));
        }
        if provider_type != "openai_compatible" {
            return Err(InferenceError::Unavailable(
                "The configured provider does not support agent text inference",
            ));
        }
        let (dialect, responses) = match catalog_code {
            Some("anthropic-api") => return Ok(Self::Anthropic),
            Some("openai-api") => return Ok(Self::OpenAiResponses),
            Some("openrouter") => (&wire::OPENROUTER, true),
            Some("mammouth") => (&MAMMOUTH, true),
            Some("deepseek") => (&wire::DEEPSEEK, true),
            Some("fireworks") => (&fireworks::DIALECT, true),
            Some("groq") => (&wire::GROQ, true),
            Some("mistral") => (&wire::MISTRAL, false),
            Some("together") => (&wire::TOGETHER, false),
            Some("cerebras") => (&cerebras::CHAT_DIALECT, false),
            // Existing Gemini installations are configured with its /openai endpoint.
            Some("gemini") => (&GEMINI, false),
            Some("xai") => (&xai::DIALECT, true),
            Some("nvidia") => (&NVIDIA, true),
            Some("huggingface") => (&wire::HUGGINGFACE, true),
            Some("cohere") => (&cohere::CHAT_DIALECT, false),
            Some("perplexity") => (&wire::PERPLEXITY, true),
            None => (&CUSTOM, false),
            Some(_) => {
                return Err(InferenceError::Unavailable(
                    "No text transport is registered for the configured provider",
                ));
            }
        };
        Ok(Self::Compatible { dialect, responses })
    }

    fn allows_empty_key(self) -> bool {
        matches!(self, Self::Ollama)
            || matches!(self, Self::Compatible { dialect, .. } if dialect == &CUSTOM)
    }
}

pub(crate) struct RigProviderSettings {
    pub(crate) protocol: RigProtocol,
    pub(crate) base_url: String,
    pub(crate) api_key: String,
    pub(crate) model: String,
}

pub(crate) struct RigDriver {
    model: DynModel<RigCompletion>,
    context_length: Option<i32>,
    relaxed_responses: Option<DynModel<RigCompletion>>,
    chat_wire: Option<wire::Chat>,
    responses_wire: Option<Responses>,
    perplexity_chat_wire: Option<wire::Chat>,
    fireworks_vision: bool,
    protocol: RigProtocol,
}

impl RigDriver {
    pub(super) fn with_context_length(mut self, context_length: Option<i32>) -> Self {
        self.context_length = context_length;
        self
    }

    pub(super) fn context_window(&self) -> Option<i32> {
        // Only the configured model can supply the maximum for this deployment.
        self.context_length
    }

    /// Builds managed Codex only from the bridge's owner-bound credential.
    pub(crate) fn new_codex(
        base_url: &str,
        model: String,
        session: CodexSession,
    ) -> Result<Self, InferenceError> {
        if !is_pinned_endpoint(base_url) {
            return Err(InferenceError::Unavailable(
                "Invalid managed ChatGPT endpoint",
            ));
        }
        let (access_token, account_id) = session.into_credentials();
        // The integration fixture substitutes only the network destination
        // after normal owner, credential and pinned endpoint admission.
        #[cfg(test)]
        let endpoint = codex_test_endpoint::for_model(&model);
        #[cfg(test)]
        let base_url = endpoint.as_deref().unwrap_or(base_url);
        Self::codex_at_endpoint(base_url, model, access_token, account_id)
    }

    fn codex_at_endpoint(
        base_url: &str,
        model: String,
        access_token: String,
        account_id: Option<String>,
    ) -> Result<Self, InferenceError> {
        let base_model = model.strip_suffix(":fast").filter(|base| !base.is_empty());
        let priority = base_model.is_some();
        let model = base_model.unwrap_or(&model);
        if model.trim().is_empty() {
            return Err(InferenceError::Unavailable("The model name is missing"));
        }
        let mut config = OpenAIConfig::with_key(&chatgpt::DIALECT, access_token)
            .with_base_url(base_url.trim_end_matches('/'));
        config.account_id = account_id;
        config.identity = Some(wire::CallerIdentity {
            originator: "codex_cli_rs".into(),
            user_agent: "codex_cli_rs/0.0.0 (Galaris)".into(),
        });
        let transport = provider_transport()?;
        let wire = Responses::new(config, model).with_strict_tools();
        Ok(Self {
            context_length: None,
            relaxed_responses: relaxed_responses(&wire, &transport),
            responses_wire: Some(wire.clone()),
            model: Model::new(wire, transport).erase(),
            chat_wire: None,
            perplexity_chat_wire: None,
            protocol: RigProtocol::Codex { priority },
            fireworks_vision: false,
        })
    }

    /// Check the wire encoding before a Work is queued. A validation
    /// driver never leaves this function and cannot send a request.
    pub(super) fn validate_catalog_request(
        settings: RigProviderSettings,
        request: &InferenceRequest,
    ) -> Result<(), InferenceError> {
        let driver = match settings.protocol {
            RigProtocol::Codex { .. } if is_pinned_endpoint(&settings.base_url) => {
                Self::codex_at_endpoint(&settings.base_url, settings.model, "validation".into(), None)?
            }
            _ => Self::new(settings)?,
        };
        driver.validate_request(request)
    }

    pub(crate) fn new(settings: RigProviderSettings) -> Result<Self, InferenceError> {
        Self::build(settings, true, false)
    }

    /// Python's legacy proxy appends its protocol path to the saved endpoint
    /// even when the SDK's model policy was inferred from a catalog alias.
    pub(super) fn with_saved_endpoint(
        settings: RigProviderSettings,
    ) -> Result<Self, InferenceError> {
        Self::build(settings, false, false)
    }

    pub(super) fn with_admitted_fireworks_vision(
        settings: RigProviderSettings,
        normalize_catalog_alias: bool,
    ) -> Result<Self, InferenceError> {
        Self::build(settings, normalize_catalog_alias, true)
    }

    fn build(
        settings: RigProviderSettings,
        normalize_catalog_alias: bool,
        input_image: bool,
    ) -> Result<Self, InferenceError> {
        let RigProviderSettings {
            protocol,
            base_url,
            api_key,
            model,
        } = settings;
        let base_url = Url::parse(&base_url)
            .ok()
            .filter(|url| {
                matches!(url.scheme(), "http" | "https")
                    && url.has_host()
                    && url.username().is_empty()
                    && url.password().is_none()
                    && url.query().is_none()
                    && url.fragment().is_none()
            })
            .ok_or(InferenceError::Unavailable("Invalid provider URL"))?;
        if model.trim().is_empty() {
            return Err(InferenceError::Unavailable("The model name is missing"));
        }
        if api_key.is_empty() && !protocol.allows_empty_key() {
            return Err(InferenceError::Unavailable(
                "The provider credential is missing",
            ));
        }
        let base_url = base_url.as_str().trim_end_matches('/');
        let transport = provider_transport()?;
        let fireworks_vision = input_image
            && matches!(protocol,
                RigProtocol::Compatible { dialect, responses: true } if dialect == &fireworks::DIALECT);
        let mut relaxed = None;
        let mut chat_wire = None;
        let mut responses_wire = None;
        let mut perplexity_chat_wire = None;
        let model = match protocol {
            RigProtocol::Codex { .. } => {
                return Err(InferenceError::Unavailable(
                    "The provider requires a managed OAuth transport",
                ));
            }
            RigProtocol::Anthropic => {
                let config = AnthropicConfig::new(api_key).with_base_url(base_url);
                let wire = config
                    .completion(model)
                    .with_tool_input_streaming(ToolInputStreaming::Off);
                Model::new(wire, transport).erase()
            }
            RigProtocol::Ollama => {
                let model = OllamaConfig::new()
                    .with_base_url(base_url.strip_suffix("/v1").unwrap_or(base_url))
                    .with_api_key(api_key)
                    .connect(transport)
                    .completion(model);
                chat_wire = Some(model.wire.clone());
                model.erase()
            }
            RigProtocol::OpenAiChat | RigProtocol::OpenAiResponses => {
                let config = OpenAIConfig::new(api_key).with_base_url(base_url);
                if protocol == RigProtocol::OpenAiChat {
                    let wire = config.chat(model).with_strict_tools();
                    chat_wire = Some(wire.clone());
                    Model::new(wire, transport).erase()
                } else {
                    let wire = Responses::new(config, model).with_strict_tools();
                    responses_wire = Some(wire.clone());
                    relaxed = relaxed_responses(&wire, &transport);
                    Model::new(wire, transport).erase()
                }
            }
            RigProtocol::Compatible { dialect, responses } => {
                // Some bridges store the complete base URL, including any
                // version or reverse-proxy prefix. Append only the operation.
                let keep_saved_path = !normalize_catalog_alias
                    || dialect == &wire::TOGETHER
                    || dialect == &xai::DIALECT
                    || dialect == &wire::DEEPSEEK
                    || dialect == &fireworks::DIALECT;
                let path = if responses {
                    dialect.quirks.responses.path
                } else {
                    dialect.quirks.completion_path
                };
                let base_url = if !keep_saved_path && dialect == &wire::PERPLEXITY {
                    perplexity::configured_base_url(base_url).into_owned()
                } else if !keep_saved_path {
                    match (path.starts_with("/v1/"), base_url.strip_suffix("/v1")) {
                        (true, Some(root)) => root.to_owned(),
                        (false, None) if dialect.name == "mammouth" => {
                            format!("{base_url}/v1")
                        }
                        _ => base_url.to_owned(),
                    }
                } else {
                    base_url.to_owned()
                };
                let mut config = OpenAIConfig::with_key(dialect, api_key).with_base_url(base_url);
                if dialect == &wire::PERPLEXITY {
                    config = perplexity::configure(config);
                } else if dialect == &NVIDIA {
                    config = nvidia::configure(config);
                } else if dialect == &xai::DIALECT {
                    config.dialect.quirks.responses.system_instructions =
                        rig_core::providers::openai::responses_api::SystemInstructionsPlacement::Instructions;
                }
                if keep_saved_path {
                    config.dialect.quirks.completion_path = "/chat/completions";
                    config.dialect.quirks.responses.path = "/responses";
                }
                if protocol.allows_empty_key() {
                    config.auth = wire::Auth::OptionalBearer;
                }
                if responses {
                    if dialect == &wire::PERPLEXITY {
                        perplexity_chat_wire = Some(config.chat(model.clone()));
                    }
                    let mut wire = config.connect(transport.clone()).responses(model).wire;
                    if fireworks_vision {
                        let facts = fireworks::admitted_vision_facts(&wire.model);
                        wire = wire.with_facts(facts);
                    }
                    responses_wire = Some(wire.clone());
                    relaxed = relaxed_responses(&wire, &transport);
                    Model::new(wire, transport).erase()
                } else {
                    let mut wire = config.chat(model);
                    if dialect == &CUSTOM {
                        // The Pydantic profile for custom connections also
                        // asks the endpoint to enforce tool schemas.
                        wire = wire.with_strict_tools();
                    }
                    chat_wire = Some(wire.clone());
                    Model::new(wire, transport).erase()
                }
            }
        };
        Ok(Self {
            context_length: None,
            model,
            relaxed_responses: relaxed,
            chat_wire,
            responses_wire,
            perplexity_chat_wire,
            fireworks_vision,
            protocol,
        })
    }

    #[cfg(test)]
    pub(crate) fn physical_call(&self) -> PhysicalRigCall<'_> {
        PhysicalRigCall::new(self, None, None)
    }

    pub(crate) fn physical_call_for(&self, call_id: Uuid) -> PhysicalRigCall<'_> {
        PhysicalRigCall::new(self, Some(call_id), None)
    }

    pub(super) fn physical_responses_for(
        &self,
        call_id: Uuid,
        streaming: bool,
    ) -> PhysicalRigCall<'_> {
        PhysicalRigCall::responses(self, call_id, streaming)
    }

    pub(crate) fn physical_image_call_for(
        &self,
        call_id: Uuid,
        image: RigMedia,
    ) -> PhysicalRigCall<'_> {
        PhysicalRigCall::new(self, Some(call_id), Some(image))
    }

    pub(super) fn supports_client_image(&self) -> bool {
        self.supports_image_input()
            || (self.protocol == RigProtocol::OpenAiChat
                && self.model.spec().is_some_and(|model| model.input.image))
    }

    pub(super) fn supports_client_pdf(&self) -> bool {
        matches!(
            self.protocol,
            RigProtocol::OpenAiChat | RigProtocol::OpenAiResponses
        )
    }

    pub(crate) fn supports_image_input(&self) -> bool {
        if self.fireworks_vision {
            return true;
        }
        let supports_wire = self.protocol == RigProtocol::OpenAiResponses
            || matches!(self.protocol, RigProtocol::Compatible { dialect, responses: true }
                if dialect == &wire::GROQ)
            || self.is_mistral_chat();
        supports_wire && self.model.spec().is_some_and(|model| model.input.image)
    }

    fn is_mistral_chat(&self) -> bool {
        matches!(self.protocol, RigProtocol::Compatible { dialect, responses: false }
            if dialect == &wire::MISTRAL)
    }

    fn is_cohere_chat(&self) -> bool {
        matches!(self.protocol, RigProtocol::Compatible { dialect, responses: false }
            if dialect == &cohere::CHAT_DIALECT)
    }

    /// Selects Chat explicitly. Its caller must admit and journal a new physical call.
    pub(crate) fn perplexity_chat(&self) -> Option<Self> {
        let wire = self.perplexity_chat_wire.clone()?;
        Some(Self {
            model: Model::new(wire.clone(), provider_transport().ok()?).erase(),
            context_length: self.context_length,
            relaxed_responses: None,
            chat_wire: Some(wire),
            responses_wire: None,
            perplexity_chat_wire: None,
            fireworks_vision: false,
            protocol: RigProtocol::Compatible {
                dialect: &wire::PERPLEXITY,
                responses: false,
            },
        })
    }

    pub(crate) fn validate_request(
        &self,
        request: &InferenceRequest,
    ) -> Result<(), InferenceError> {
        self.check_encoding(request, false)
    }

    /// Direct v1 callers supply explicit options. Reject an encoding that
    /// would drop a control or replace it with a provider default.
    pub(crate) fn validate_direct_request(
        &self,
        request: &InferenceRequest,
    ) -> Result<(), InferenceError> {
        self.check_encoding(request, true)
    }

    fn check_encoding(
        &self,
        request: &InferenceRequest,
        strict: bool,
    ) -> Result<(), InferenceError> {
        let prepared = InferenceFacade::request_for_driver(request)?;
        let relaxed = needs_relaxed_tool(&prepared.output);
        let mut completion = self.completion_request(prepared, None, None)?;
        if strict {
            let parameters = &request.parameters;
            let effort = parameters.additional.get("reasoning_effort");
            let reasoning = completion
                .options
                .reasoning
                .and_then(|reasoning| match reasoning {
                    Reasoning::Off => Some("none"),
                    Reasoning::Effort(effort) => Some(effort.as_str()),
                    _ => None,
                })
                .or_else(|| {
                    let raw = completion.additional_params.as_ref()?;
                    raw["reasoning_effort"]
                        .as_str()
                        .or_else(|| raw.pointer("/reasoning/effort")?.as_str())
                });
            if parameters.temperature.is_some() && parameters.temperature != completion.temperature
                || parameters.top_p.is_some() && parameters.top_p != completion.options.top_p
                || parameters.max_output_tokens.is_some()
                    && parameters.max_output_tokens != completion.max_tokens
                || effort.is_some_and(|requested| requested.as_str() != reasoning)
            {
                return Err(InferenceError::InvalidRequest(
                    "Unsupported explicit model control",
                ));
            }
            completion.options.on_unsupported = Some(OnUnsupported::Error);
        }
        let chat = self.relaxed_chat(relaxed)?;
        let model = chat
            .as_ref()
            .unwrap_or_else(|| self.responses_model(relaxed));
        model.check(&completion).map_err(|_| {
            InferenceError::InvalidRequest("The provider cannot encode the requested parameters")
        })
    }

    pub(super) fn raw_reasoning_policy(&self) -> RawReasoningPolicy {
        if matches!(self.protocol, RigProtocol::Compatible { dialect, .. } if dialect == &wire::DEEPSEEK)
            && !deepseek::adjustable(self.model.id())
            || self.perplexity_responses() == Some(false)
            || matches!(self.protocol, RigProtocol::Compatible { dialect, .. }
                if dialect == &xai::DIALECT && !crate::bridge::xai::supports_reasoning(self.model.id()))
            || self.is_cohere_chat() && !cohere::supports_reasoning(self.model.id())
        {
            return RawReasoningPolicy::Omit;
        }
        if matches!(self.protocol, RigProtocol::Compatible { dialect, .. } if dialect == &wire::GROQ)
        {
            if !groq::accepts_reasoning_effort(self.model.id()) {
                return RawReasoningPolicy::Omit;
            }
            if groq::accepts_default_alias(self.model.id()) {
                return RawReasoningPolicy::GroqDefaultAlias;
            }
        }
        RawReasoningPolicy::Strict
    }

    fn perplexity_responses(&self) -> Option<bool> {
        match self.protocol {
            RigProtocol::Compatible { dialect, responses } if dialect == &wire::PERPLEXITY => {
                Some(responses)
            }
            _ => None,
        }
    }

    fn relaxed_chat(&self, relaxed: bool) -> Result<Option<DynModel<RigCompletion>>, InferenceError> {
        self
            .chat_wire
            .as_ref()
            .filter(|wire| relaxed && wire.strict_tools)
            .map(|wire| {
                let mut wire = wire.clone();
                wire.strict_tools = false;
                Ok::<_, InferenceError>(Model::new(wire, provider_transport()?).erase())
            })
            .transpose()
    }

    fn responses_model(&self, relaxed: bool) -> &DynModel<RigCompletion> {
        self.relaxed_responses
            .as_ref()
            .filter(|_| relaxed)
            .unwrap_or(&self.model)
    }

    fn completion_request(
        &self,
        request: InferenceRequest,
        image: Option<&RigMedia>,
        evidence: Option<&PhysicalEvidence>,
    ) -> Result<CompletionRequest, InferenceError> {
        let codex = matches!(self.protocol, RigProtocol::Codex { .. });
        let output_limit = request.parameters.max_output_tokens.or_else(|| {
            if matches!(self.protocol,RigProtocol::OpenAiChat | RigProtocol::OpenAiResponses) {
                generation_capacity::published_default(
                    &request,
                    self.model.spec()?,
                    image,
                    evidence,
                )
            } else {
                None
            }
        });
        let complete_history = request
            .history
            .last()
            .is_some_and(|message| {
                matches!(message.role, PromptRole::OutputRetryFeedback | PromptRole::AssistantPrefill)
            });
        if image.as_ref().is_some_and(|image| {
            if image.from_client {
                (image.has_pdf() && !self.supports_client_pdf())
                    || (image.has_image() && !self.supports_client_image())
            } else {
                image.has_pdf() || !self.supports_image_input()
            }
        }) {
            return Err(InferenceError::InvalidRequest(
                "The selected provider model does not support image input",
            ));
        }
        let history = retry_history::encode(request.history)?;
        let mut completion = if complete_history {
            CompletionRequest::from(history)
        } else {
            CompletionRequest::new(request.prompt).messages(history)
        };
        if !request.system_prompt.is_empty() {
            completion = completion.preamble(request.system_prompt);
        }
        // The ChatGPT subscription wire rejects limits and sampling controls.
        if !codex {
            completion.temperature = request.parameters.temperature;
            completion.max_tokens = output_limit;
            if let Some(top_p) = request.parameters.top_p {
                completion = completion.top_p(top_p);
            }
        }
        if codex && matches!(request.output, Output::Json { .. }) {
            return Err(InferenceError::InvalidRequest(
                "This model requires a result tool for JSON output",
            ));
        }
        let mut controls = request.parameters.additional;
        if codex && matches!(request.origin, InferenceOrigin::Deep { .. })
            && controls.get("reasoning_effort").and_then(Value::as_str) != Some("none")
        {
            controls.entry("reasoning_summary".to_owned()).or_insert_with(|| Value::from("auto"));
        }
        match (controls.remove("response_format"), request.output) {
            (Some(format), Output::Json { name, schema })
                if format == serde_json::json!({"type":"json_object"})
                    && name == "json_object"
                    && schema == serde_json::json!({"type":"object"})
                    && (matches!(
                        self.protocol,
                        RigProtocol::OpenAiChat | RigProtocol::OpenAiResponses
                    ) || matches!(self.protocol, RigProtocol::Compatible { dialect, responses: false }
                            if dialect.quirks.supports_response_format)) =>
            {
                // Keep the terminal object validator while avoiding a strict
                // JSON Schema with unspecified properties on the Chat wire.
                completion = completion.additional_params(
                    if self.protocol == RigProtocol::OpenAiResponses {
                        serde_json::json!({"text":{"format":format}})
                    } else {
                        serde_json::json!({"response_format":format})
                    },
                );
            }
            (Some(format), Output::Text)
                if format["type"] == "json_schema" && format["json_schema"]["strict"] == false =>
            {
                let schema = &format["json_schema"];
                validate_output_name(schema["name"].as_str().unwrap_or_default())?;
                if !schema["schema"].is_object()
                    || !super::chat_proxy::format::local(&schema["schema"])
                {
                    return Err(InferenceError::InvalidRequest("Expected a local schema"));
                }
                let body = if matches!(
                    self.protocol,
                    RigProtocol::OpenAiResponses
                        | RigProtocol::Codex { .. }
                        | RigProtocol::Compatible {
                            responses: true,
                            ..
                        }
                ) {
                    serde_json::json!({"text":{"format":{"type":"json_schema","name":schema["name"],"schema":schema["schema"],"strict":false}}})
                } else {
                    serde_json::json!({"response_format":format})
                };
                completion = completion.additional_params(body);
            }
            (Some(_), _) => {
                return Err(InferenceError::InvalidRequest(
                    "Unsupported response format",
                ));
            }
            (None, Output::Text) => {}
            (None, Output::Json { name, mut schema }) => {
                validate_output_name(&name)?;
                let properties = schema
                    .as_object_mut()
                    .ok_or(InferenceError::InvalidRequest(
                        "Expected an object JSON schema",
                    ))?;
                properties.insert("title".to_owned(), Value::String(name));
                let schema = rig_core::schemars::Schema::try_from(schema).map_err(|_| {
                    InferenceError::InvalidRequest("Invalid structured output schema")
                })?;
                completion = completion.output_schema(schema);
            }
            (None, Output::ToolJson { name, mut schema }) => {
                validate_output_name(&name)?;
                let definition = schema
                    .as_object_mut()
                    .ok_or(InferenceError::InvalidRequest(
                        "Expected an object JSON schema",
                    ))?;
                let description = match definition.remove("description") {
                    Some(Value::String(description)) => description,
                    _ => "The final response which ends this conversation".to_owned(),
                };
                let name = ToolName::new(name).map_err(|_| {
                    InferenceError::InvalidRequest("Invalid structured output name")
                })?;
                let choice = if self
                    .model
                    .capabilities()
                    .completion
                    .rejects_forced_tool_choice
                {
                    ToolChoice::Auto
                } else {
                    ToolChoice::Required
                };
                if matches!(
                    self.protocol,
                    RigProtocol::OpenAiChat
                        | RigProtocol::OpenAiResponses
                        | RigProtocol::Codex { .. }
                        | RigProtocol::Compatible { .. }
                ) {
                    project_openai_schema(&mut schema);
                }
                completion = completion
                    .tool(ToolDefinition::new(name, description, schema))
                    .tool_choice(choice);
            }
            (None, Output::Registered { .. }) => {
                return Err(InferenceError::InvalidRequest(
                    "Resolve registered output through the inference facade.",
                ));
            }
            (None, Output::Decision { .. }) => {
                return Err(InferenceError::InvalidRequest(
                    "The model does not provide specialized decisions.",
                ));
            }
        }
        let cerebras_chat = matches!(self.protocol, RigProtocol::Compatible { dialect, responses: false }
            if dialect == &cerebras::CHAT_DIALECT);
        let groq_responses = match self.protocol {
            RigProtocol::Compatible { dialect, responses } if dialect == &wire::GROQ => {
                Some(responses)
            }
            _ => None,
        };
        let reasoning_policy = self.raw_reasoning_policy();
        let cohere_chat = self.is_cohere_chat();
        let fireworks_responses = match self.protocol {
            RigProtocol::Compatible { dialect, responses } if dialect == &fireworks::DIALECT => {
                Some(responses)
            }
            _ => None,
        };
        let mistral_chat = self.is_mistral_chat();
        let together_chat = matches!(self.protocol, RigProtocol::Compatible { dialect, responses: false }
            if dialect == &wire::TOGETHER);
        let perplexity_responses = self.perplexity_responses();
        let nvidia_responses = match self.protocol {
            RigProtocol::Compatible { dialect, responses } if dialect == &NVIDIA => Some(responses),
            _ => None,
        };
        if self.protocol == RigProtocol::Ollama {
            crate::bridge::ollama::adapt_chat(&mut completion, &mut controls)
                .map_err(InferenceError::InvalidRequest)?;
            return Ok(completion);
        }
        if let RigProtocol::Compatible { dialect, responses } = self.protocol
            && dialect == &xai::DIALECT
        {
            crate::bridge::xai::adapt(self.model.id(), responses, &mut completion, &mut controls)
                .map_err(InferenceError::InvalidRequest)?;
            return Ok(completion);
        }
        let deepseek_responses = match self.protocol {
            RigProtocol::Compatible { dialect, responses } if dialect == &wire::DEEPSEEK => {
                deepseek::adapt(self.model.id(), responses, &mut completion, &mut controls)
                    .map_err(InferenceError::InvalidRequest)?;
                Some(responses)
            }
            _ => None,
        };
        if let Some(responses) = fireworks_responses {
            fireworks::normalize_reasoning(responses, &mut controls);
        }
        if together_chat {
            together::normalize_reasoning(&mut controls);
        }
        if let Some(responses) = perplexity_responses {
            perplexity::normalize_reasoning(responses, &mut controls);
        }
        if let Some(responses) = nvidia_responses {
            nvidia::normalize_reasoning(responses, &mut controls, &mut completion);
        }
        for (field, value) in controls {
            if matches!(self.protocol, RigProtocol::OpenAiResponses | RigProtocol::Codex { .. }) {
                let option = match field.as_str() {
                    "include"
                        if value
                            .as_array()
                            .is_some_and(|items| items.iter().all(Value::is_string)) =>
                    {
                        Some(serde_json::json!({"include":value}))
                    }
                    "reasoning_summary"
                        if matches!(value.as_str(), Some("auto" | "concise" | "detailed")) =>
                    {
                        Some(serde_json::json!({"reasoning":{"summary":value}}))
                    }
                    "verbosity" if matches!(value.as_str(), Some("low" | "medium" | "high")) => {
                        Some(serde_json::json!({"text":{"verbosity":value}}))
                    }
                    _ => None,
                };
                if let Some(option) = option {
                    completion = completion.additional_params(option);
                    continue;
                }
            }
            if self.protocol == RigProtocol::OpenAiChat
                || matches!(self.protocol,RigProtocol::Compatible{dialect,responses:false} if dialect==&CUSTOM)
            {
                match field.as_str() {
                    // Bound to the actual functions in ToolTurn::configure.
                    "parallel_tool_calls" if value.is_boolean() => continue,
                    "stop" if valid_stop(&value) => {
                        let reasoning = self.protocol == RigProtocol::OpenAiChat
                            && self.model.spec().is_some_and(|spec| {
                                !matches!(spec.reasoning, rig_core::catalog::ReasoningSupport::None)
                            });
                        if !reasoning {
                            completion =
                                completion.additional_params(serde_json::json!({"stop":value}));
                        }
                        continue;
                    }
                    "presence_penalty" | "frequency_penalty"
                        if value.is_number() =>
                    {
                        if self
                            .model
                            .spec()
                            .is_none_or(|spec| spec.sampling != Some(Sampling::Never))
                        {
                            completion =
                                completion.additional_params(serde_json::json!({(field):value}));
                        }
                        continue;
                    }
                    _ => {}
                }
            }
            if fireworks_responses.is_some_and(|responses| {
                fireworks::apply_control(&mut completion, responses, &field, &value)
            }) {
                continue;
            }
            if cohere_chat && cohere::apply_chat_control(&mut completion, &field, &value) {
                continue;
            }
            if mistral_chat && mistral::apply_chat_control(&mut completion, &field, &value) {
                continue;
            }
            if together_chat && together::apply_chat_control(&mut completion, &field, &value) {
                continue;
            }
            if nvidia_responses.is_some_and(|responses| {
                nvidia::apply_control(&mut completion, responses, &field, &value)
            }) {
                continue;
            }
            if perplexity_responses.is_some_and(|responses| {
                perplexity::apply_control(&mut completion, responses, &field, &value)
            }) {
                continue;
            }
            completion = match field.as_str() {
                "reasoning_effort" if reasoning_policy == RawReasoningPolicy::Omit => completion,
                "reasoning_effort"
                    if matches!(self.protocol, RigProtocol::Compatible { dialect, responses: false }
                        if dialect == &CUSTOM) =>
                {
                    // Private gateways own their model catalogue. Forward the
                    // validated Chat field even when Rig has no model spec.
                    let effort = super::profile_selection::normalized_profile_effort(value.as_str())
                        .ok_or(InferenceError::InvalidRequest("Unsupported reasoning effort"))?;
                    completion.additional_params(serde_json::json!({"reasoning_effort": effort}))
                }
                "reasoning_effort"
                    if (groq_responses.is_some()
                        || cohere_chat
                        || together_chat
                        || fireworks_responses.is_some())
                        && value.is_null() =>
                {
                    completion
                }
                "reasoning_effort"
                    if reasoning_policy == RawReasoningPolicy::GroqDefaultAlias
                        && value.as_str() == Some("default") =>
                {
                    completion.reasoning(Reasoning::Effort(Effort::High))
                }
                "reasoning_effort" => completion.reasoning(reasoning(&value)?),
                field
                    if groq_responses
                        .is_some_and(|responses| groq::omits_control(responses, field)) =>
                {
                    completion
                }
                "user" if groq_responses == Some(false) => {
                    let user = value
                        .as_str()
                        .ok_or(InferenceError::InvalidRequest("The user must be a string"))?;
                    completion.additional_params(serde_json::json!({"user": user}))
                }
                "seed" if codex => completion,
                "seed" if value.is_i64() && !value.is_u64() => {
                    completion.additional_params(serde_json::json!({"seed":value}))
                }
                "seed" => completion.seed(value.as_u64().ok_or(InferenceError::InvalidRequest(
                    "The seed must be an integer",
                ))?),
                field if cerebras_chat && cerebras::IGNORED_CHAT_FIELDS.contains(&field) => {
                    completion
                }
                _ => {
                    return Err(InferenceError::InvalidRequest(
                        "The requested model parameter is unsupported",
                    ));
                }
            };
        }
        if groq_responses.is_none()
            && fireworks_responses.is_none()
            && !mistral_chat
            && !together_chat
            && perplexity_responses.is_none()
            && nvidia_responses.is_none()
            && deepseek_responses.is_none()
        {
            self.adapt_sampling(&mut completion);
        }
        if let Some(responses) = groq_responses {
            groq::adapt_request(self.model.id(), responses, &mut completion);
        } else if let Some(responses) = fireworks_responses {
            fireworks::adapt_request(&mut completion, responses);
        } else if let Some(responses) = perplexity_responses {
            perplexity::adapt_request(responses, &mut completion);
        } else if let Some(responses) = nvidia_responses {
            nvidia::adapt_request(responses, &mut completion);
        } else if mistral_chat {
            mistral::adapt_chat_request(&mut completion);
        } else if together_chat {
            together::adapt_chat_request(&mut completion);
        } else if cohere_chat {
            cohere::adapt_chat_request(&mut completion);
        } else if let Some(effort) = self.compatible_responses_effort(completion.options.reasoning)
        {
            // Rig does not map typed reasoning options for these Responses dialects.
            completion.options.reasoning = None;
            completion =
                completion.additional_params(serde_json::json!({"reasoning": {"effort": effort}}));
        } else if cerebras_chat {
            cerebras::adapt_chat_request(self.model.id(), &mut completion);
        } else if let Some(effort) = self.gemini_chat_effort(completion.options.reasoning) {
            // Gemini's OpenAI-compatible Chat endpoint takes a flat reasoning_effort.
            completion.options.reasoning = None;
            completion =
                completion.additional_params(serde_json::json!({"reasoning_effort": effort}));
        }
        if matches!(self.protocol, RigProtocol::Codex { priority: true }) {
            completion =
                completion.additional_params(serde_json::json!({"service_tier": "priority"}));
        } else if matches!(self.protocol, RigProtocol::OpenAiResponses)
            || matches!(self.protocol, RigProtocol::Compatible { dialect, responses: true }
                if matches!(dialect.name, "mammouth" | "openrouter"))
        {
            completion = completion.additional_params(serde_json::json!({"store": false}));
        }
        if matches!(self.protocol, RigProtocol::Compatible { dialect, responses: true }
            if dialect == &wire::PERPLEXITY || dialect == &NVIDIA || dialect == &wire::DEEPSEEK)
        {
            compatible::strip_provider_items(&mut completion);
        }
        Ok(completion)
    }

    fn compatible_responses_effort(&self, reasoning: Option<Reasoning>) -> Option<&'static str> {
        let RigProtocol::Compatible {
            dialect,
            responses: true,
        } = self.protocol
        else {
            return None;
        };
        let reasoning = reasoning?;
        if dialect == &wire::HUGGINGFACE {
            // These routers own the model-specific restrictions for the selected upstream.
            return match reasoning {
                Reasoning::Off => Some("none"),
                Reasoning::Effort(effort) => Some(effort.as_str()),
                _ => None,
            };
        }
        None
    }

    fn gemini_chat_effort(&self, reasoning: Option<Reasoning>) -> Option<&'static str> {
        if !matches!(self.protocol, RigProtocol::Compatible { dialect, responses: false }
            if dialect == &GEMINI)
            || self.model.id() != Some("gemini-2.5-flash")
        {
            return None;
        }
        match reasoning? {
            Reasoning::Off => Some("none"),
            Reasoning::Effort(Effort::Minimal | Effort::Low) => Some("low"),
            Reasoning::Effort(Effort::Medium) => Some("medium"),
            Reasoning::Effort(Effort::High | Effort::XHigh | Effort::Max) => Some("high"),
            _ => None,
        }
    }

    fn adapt_sampling(&self, completion: &mut CompletionRequest) {
        let reasoning = completion.options.reasoning;
        if self.protocol == RigProtocol::Anthropic
            && (reasoning.is_some_and(|reasoning| reasoning != Reasoning::Off)
                || self
                    .model
                    .spec()
                    .is_some_and(|model| model.sampling == Some(Sampling::Never)))
        {
            completion.temperature = None;
            completion.options.top_p = None;
            return;
        }
        let Some(temperature) = completion.temperature else {
            return;
        };
        // Pydantic's OpenAI profile knows GPT-5.5 reasons by default. Rig
        // 0.45 has no explicit sampling rule for these two models.
        let openai_thinking = matches!(
            self.protocol,
            RigProtocol::OpenAiChat | RigProtocol::OpenAiResponses
        ) && self
            .model
            .spec()
            .is_some_and(|model| match model.id.as_str() {
                "gpt-5.5" => reasoning != Some(Reasoning::Off),
                "gpt-5.5-pro" => true,
                _ => false,
            });
        if openai_thinking {
            completion.temperature = None;
            return;
        }

        // A bare temperature does not activate Rig's generation-option checks.
        // Enable them only on a dry run to omit that one refused control.
        let mut probe = CompletionRequest::new("check temperature");
        probe.temperature = Some(temperature);
        probe.max_tokens = completion.max_tokens;
        probe.options.reasoning = reasoning;
        probe.options.on_unsupported = Some(OnUnsupported::Error);
        if matches!(self.model.check(&probe), Err(CheckError::Unsupported(refusals))
            if refusals.iter().any(|refusal| refusal.option == "temperature"))
        {
            completion.temperature = None;
        } else if self.protocol == RigProtocol::Anthropic {
            // Anthropic accepts a temperature through 1.0 and requires a
            // single sampling control. The configured temperature wins.
            completion.temperature = Some(temperature.clamp(0.0, 1.0));
            completion.options.top_p = None;
        }
    }
}

fn relaxed_responses(
    wire: &Responses,
    transport: &ReqwestClient,
) -> Option<DynModel<RigCompletion>> {
    wire.strict_tools.then(|| {
        let mut wire = wire.clone();
        wire.strict_tools = false;
        Model::new(wire, transport.clone()).erase()
    })
}

fn validate_output_name(name: &str) -> Result<(), InferenceError> {
    if name.is_empty()
        || !name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
    {
        return Err(InferenceError::InvalidRequest(
            "Invalid structured output name",
        ));
    }
    Ok(())
}

pub(crate) fn provider_transport() -> Result<ReqwestClient, InferenceError> {
    static TRANSPORT: OnceLock<Result<ReqwestClient, InferenceError>> = OnceLock::new();
    TRANSPORT
        .get_or_init(|| {
            // The SQLx and HTTP transports use the same Rustls ring implementation.
            crate::core::tls::install_default();
            reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .retry(reqwest::retry::never())
                .build()
                .map(ReqwestClient::from)
                .map_err(|_| InferenceError::Unavailable("Could not initialize provider transport"))
        })
        .as_ref()
        .cloned()
        .map_err(|_| InferenceError::Unavailable("Could not initialize provider transport"))
}

fn valid_stop(value: &Value) -> bool {
    match value {
        Value::String(s) => !s.is_empty(),
        Value::Array(values) => {
            !values.is_empty()
                && values
                    .iter()
                    .all(|v| v.as_str().is_some_and(|s| !s.is_empty()))
        }
        _ => false,
    }
}

fn reasoning(value: &Value) -> Result<Reasoning, InferenceError> {
    Ok(match value.as_str() {
        Some("none") => Reasoning::Off,
        Some("low" | "minimal") => Effort::Low.into(),
        Some("medium") => Effort::Medium.into(),
        Some("high") => Effort::High.into(),
        Some("xhigh") => Effort::XHigh.into(),
        Some("max") => Effort::Max.into(),
        _ => {
            return Err(InferenceError::InvalidRequest(
                "Unsupported reasoning effort",
            ));
        }
    })
}

impl InferenceDriver for RigDriver {
    fn stream(&self, request: InferenceRequest) -> DriverStream {
        self.stream_physical_call(request, None, None)
    }
}

impl RigDriver {
    /// The external JSON Responses protocol uses unary HTTP for API keys.
    /// Managed Codex requires its native SSE transport even for this client.
    pub(super) fn supports_opaque_input(&self) -> bool {
        matches!(self.protocol,RigProtocol::OpenAiResponses | RigProtocol::Codex { .. })
    }

    fn native_responses_call(
        &self,
        request: InferenceRequest,
        evidence: Arc<PhysicalEvidence>,
        sender: Option<tokio::sync::mpsc::Sender<Value>>,
        image: Option<RigMedia>,
        require_terminal_authorization:bool,
    ) -> DriverStream {
        let run_id = request.run_id;
        let validate_before_publication = require_terminal_authorization || matches!(request.output, Output::Json { .. });
        let configured = self
            .completion_request(request, image.as_ref(), Some(&evidence))
            .and_then(|request| match evidence.tools.get() {
                Some(tools) if tools.preserve_client_history => {
                    tools.configure(request, self.protocol)
                }
                Some(_) => Err(InferenceError::InvalidRequest(
                    "Unsupported Responses tools",
                )),
                None => Ok(request),
            })
            .and_then(|mut request| {
                if let Some(media) = image {
                    media.attach(&mut request.chat_history)?;
                }
                Ok(request)
            });
        let request = match configured {
            Ok(request)
                if matches!(self.protocol, RigProtocol::Compatible { dialect, .. }
                if dialect == &NVIDIA || dialect == &wire::DEEPSEEK) =>
            {
                request
            }
            Ok(request) => request.additional_params(serde_json::json!({"store": false})),
            Err(error) => return Box::pin(stream::iter([Err(error)])),
        };
        let request = match evidence.opaque_input.get() {
            Some(items) if self.supports_opaque_input() => {
                request.additional_params(serde_json::json!({"input":items}))
            }
            Some(_) => return Box::pin(stream::iter([Err(InferenceError::InvalidRequest(
                "Unsupported Responses replay for this provider",
            ))])),
            None => request,
        };
        evidence.check_context(self, &request);
        let context = evidence.observe_run(run_id);
        if let Some(sender) = sender {
            let reply = self
                .responses_wire
                .clone()
                .ok_or(InferenceError::Unavailable(
                    "The admitted model does not expose a Responses wire",
                ))
                .and_then(|wire| {
                    let transport = responses_transport::ResponsesRelay::new(
                        provider_transport()?,
                        sender,
                        evidence.clone(),
                        validate_before_publication,
                    );
                    Model::new(wire, transport)
                        .erase()
                        .stream_observed(request, context)
                        .map_err(provider_error)
                });
            return match reply {
                Ok(reply) => project_rig_reply(
                    reply,
                    RigReplyProjection {
                        stream_scope: evidence.call_id.unwrap_or(run_id),
                        evidence: Some(evidence),
                        protocol: self.protocol,
                        expects_json: false,
                        output_tool: None,
                        native_responses: true,
                        stream_summary: false,
                    },
                ),
                Err(error) => Box::pin(stream::iter([Err(error)])),
            };
        }
        let pending: futures_util::future::BoxFuture<
            'static,
            Result<CompletionResponse, ProviderError>,
        > = if matches!(self.protocol, RigProtocol::Codex { .. }) {
            let reply = self.model.stream_observed(request, context);
            Box::pin(async move { reply?.finish().await })
        } else {
            Box::pin(self.model.call_observed(request, context))
        };
        Box::pin(async_stream::stream! {
            let response = match pending.await {
                Ok(response) => response,
                Err(error) => {
                    evidence.record_error(&error);
                    yield Err(provider_error(error));
                    return;
                }
            };
            let proposals = native_tools::responses_proposals(&response,&evidence);
            let accepted=proposals.as_ref().is_some_and(|items|!items.is_empty());
            let terminal=native_responses_completion(response,&evidence,accepted);
            if terminal.finish_reason.as_deref()==Some("tool_calls") {
                for message in proposals.unwrap_or_default(){
                    yield Ok(DriverEvent::Message(message));
                }
            }
            yield Ok(DriverEvent::Completed(terminal));
        })
    }

    fn stream_physical_call(
        &self,
        request: InferenceRequest,
        evidence: Option<Arc<PhysicalEvidence>>,
        image: Option<RigMedia>,
    ) -> DriverStream {
        let run_id = request.run_id;
        let stream_scope = evidence
            .as_ref()
            .and_then(|evidence| evidence.call_id)
            .unwrap_or(run_id);
        let protocol = self.protocol;
        let stream_summary = matches!(protocol, RigProtocol::Codex { .. })
            && matches!(request.origin, InferenceOrigin::Deep { .. });
        let expects_json = matches!(request.output, Output::Json { .. });
        let tools = evidence.as_ref().and_then(|value| value.tools.get());
        let relaxed = needs_relaxed_tool(&request.output)
            || tools.is_some_and(ToolTurn::needs_relaxed_schema);
        let output_tool: Option<Arc<str>> = match &request.output {
            Output::ToolJson { name, .. } => Some(Arc::from(name.as_str())),
            _ => None,
        };
        let reply = self.completion_request(request, image.as_ref(), evidence.as_deref()).and_then(|request| {
            let mut request = match tools {
                Some(tools) => tools.configure(request, self.protocol)?,
                None => request,
            };
            if let Some(media) = image {
                media.attach(&mut request.chat_history)?;
            }
            if let Some(evidence) = &evidence {
                evidence.check_context(self, &request);
            }
            let chat = if let Some((wire, name)) = self.chat_wire.as_ref().zip(output_tool.as_ref())
            {
                let mut wire = wire.clone();
                wire.strict_tools &= !relaxed;
                let transport =
                    tool_name::ToolNameFragments::new(provider_transport()?, name.clone());
                Some(Model::new(wire, transport).erase())
            } else {
                self.relaxed_chat(relaxed)?
            };
            let model = chat
                .as_ref()
                .unwrap_or_else(|| self.responses_model(relaxed));
            match evidence.as_ref() {
                Some(evidence) => model.stream_observed(request, evidence.observe_run(run_id)),
                None => model.stream(request),
            }
            .map_err(provider_error)
        });
        let reply = match reply {
            Ok(reply) => reply,
            Err(error) => return Box::pin(stream::iter([Err(error)])),
        };
        project_rig_reply(
            reply,
            RigReplyProjection {
                stream_scope,
                protocol,
                evidence,
                output_tool,
                expects_json,
                native_responses: false,
                stream_summary,
            },
        )
    }
}

struct RigReplyProjection {
    stream_summary: bool,
    stream_scope: Uuid,
    protocol: RigProtocol,
    evidence: Option<Arc<PhysicalEvidence>>,
    output_tool: Option<Arc<str>>,
    expects_json: bool,
    native_responses: bool,
}

fn project_rig_reply(reply: CompletionStream, projection: RigReplyProjection) -> DriverStream {
    let RigReplyProjection {
        stream_summary,
        stream_scope,
        protocol,
        evidence,
        output_tool,
        expects_json,
        native_responses,
    } = projection;
    Box::pin(stream::unfold(Some((reply, false, true)), move |reply| {
        let evidence = evidence.clone();
        let output_tool = output_tool.clone();
        async move {
            let (mut reply, mut saw_frame, mut only_text) = reply?;
            while let Some(item) = reply.next().await {
                match item {
                    Ok(Item::Event(event)) => {
                        saw_frame = true;
                        only_text &= matches!(
                            &event,
                            StreamEvent::Start {
                                kind: PartKind::Text,
                                ..
                            } | StreamEvent::Text { .. }
                                | StreamEvent::End {
                                    content: AssistantContent::Text(_),
                                    ..
                                }
                        );
                        let stream_id = || format!("{stream_scope}:{}", event.part().index());
                        let message = match event {
                            StreamEvent::Reasoning { ref text, .. } if stream_summary && !text.is_empty() => {
                                AIMessage::thinking(text.clone(), stream_id())
                            }
                            StreamEvent::Text { ref text, .. } if !text.is_empty() => {
                                AIMessage::text(text.clone(), stream_id())
                            }
                            StreamEvent::End {
                                content: AssistantContent::Text(ref text),
                                ..
                            } if !text.text.is_empty() => {
                                snapshot(AIMessage::text(text.text.clone(), stream_id()))
                            }
                            StreamEvent::End {
                                content: AssistantContent::Reasoning(ref reasoning),
                                ..
                            } if !reasoning.redacted && !reasoning.text.is_empty() => {
                                snapshot(AIMessage::thinking(reasoning.text.clone(), stream_id()))
                            }
                            StreamEvent::End {
                                content: AssistantContent::ToolCall(ref call),
                                ..
                            } if output_tool.is_none()
                                && call.function.invalid_arguments.is_none() =>
                            {
                                snapshot(AIMessage {
                                    message_type: MessageType::Tool,
                                    tool_name: Some(call.function.name.to_string()),
                                    tool_arguments: Some(call.function.arguments.clone()),
                                    tool_call_external_id: call
                                        .id
                                        .provider()
                                        .map(|id| id.as_str().to_owned()),
                                    ..AIMessage::text(String::new(), stream_id())
                                })
                            }
                            _ => continue,
                        };
                        return Some((
                            Ok(DriverEvent::Message(message)),
                            Some((reply, saw_frame, only_text)),
                        ));
                    }
                    Ok(Item::Unknown(_)) => {
                        saw_frame = true;
                        only_text = false;
                    }
                    Err(error) => {
                        if let Some(evidence) = &evidence {
                            if saw_frame {
                                evidence.record_partial_failure(
                                    protocol,
                                    &reply.partial(),
                                    &error,
                                    only_text,
                                );
                            } else {
                                evidence.record_error(&error);
                            }
                        }
                        return Some((Err(provider_error(error)), None));
                    }
                }
            }
            let result = reply
                .finish()
                .await
                .map_err(provider_error)
                .map(|response| {
                    if let Some(evidence) = &evidence
                        && matches!(protocol, RigProtocol::OpenAiChat | RigProtocol::Compatible { responses: false, .. })
                        && let Some(id) = response.response_id()
                        && !id.trim().is_empty()
                        && id.chars().count() <= 300
                        && !id.chars().any(char::is_control)
                    {
                        let _ = evidence.chat_response_id.set(id.to_owned());
                    }
                    if let Some(tools) = evidence.as_ref().and_then(|value| value.tools.get()) {
                        tools.capture(&response);
                    }
                    if let Some(evidence) = evidence.as_ref().filter(|_| native_responses) {
                        let proposals = native_tools::responses_proposals(&response, evidence)
                            .is_some_and(|items| !items.is_empty());
                        DriverEvent::Completed(native_responses_completion(
                            response, evidence, proposals,
                        ))
                    } else {
                        DriverEvent::Completed(completion(
                            response,
                            expects_json,
                            output_tool.as_deref(),
                        ))
                    }
                });
            Some((result, None))
        }
    }))
}

fn native_responses_completion(
    response: CompletionResponse,
    evidence: &PhysicalEvidence,
    proposals: bool,
) -> Completion {
    let document = valid_native_responses(&response, proposals).then(|| response.raw.clone());
    let mut result = completion(response, false, None);
    if let Some(document) = document {
        if proposals {
            result.finish_reason = Some("tool_calls".into());
        }
        evidence.record_native_responses_document(document);
    } else {
        // Preserve measured tokens for a rejected terminal document.
        result.finish_reason = Some("error".into());
    }
    result
}

fn valid_native_responses(response: &CompletionResponse, proposals: bool) -> bool {
    let raw = &response.raw;
    response.error.is_none()
        && response.aborted.is_none()
        && response.response_id().is_some_and(|id| {
            !id.is_empty()
                && !id.contains('\0')
                && raw["id"].as_str() == Some(id)
        })
        && raw["object"] == "response"
        && raw["error"].is_null()
        && match (raw["status"].as_str(), response.finish_reason()) {
            (Some("completed"), Some(FinishReason::Stop) | None) => true,
            (Some("completed"), Some(FinishReason::ToolCalls)) => proposals,
            (Some("incomplete"), Some(FinishReason::Length)) if !proposals => {
                raw["incomplete_details"]["reason"] == "max_output_tokens"
            }
            _ => false,
        }
        && raw["output"].as_array().is_some_and(|items| {
            items.iter().all(|item| {
                matches!(item["type"].as_str(), Some("message" | "reasoning"))
                    || proposals && item["type"] == "function_call"
            })
        })
}

fn snapshot(mut message: AIMessage) -> AIMessage {
    message.stream_mode = StreamMode::Snapshot;
    message.stream_complete = Some(true);
    message
}

fn completion(
    response: CompletionResponse,
    expects_json: bool,
    output_tool: Option<&str>,
) -> Completion {
    let finish_reason = if response.aborted.is_some() {
        Some("cancelled")
    } else if response.error.is_some() {
        Some("error")
    } else {
        match response.finish_reason() {
            Some(FinishReason::Stop) => {
                match response.raw.get("stop_reason").and_then(Value::as_str) {
                    Some("pause_turn") => Some("pause_turn"),
                    _ => Some("stop"),
                }
            }
            Some(FinishReason::Length) => Some("length"),
            Some(FinishReason::ToolCalls) => Some("tool_calls"),
            Some(FinishReason::ContentFilter) => Some("content_filter"),
            Some(_) => Some("error"),
            None => None,
        }
    };
    let text = response.text();
    let output_retry_assistant = if output_tool.is_some()
        && response.unfinished_calls().next().is_none()
        && matches!(finish_reason, None | Some("stop" | "tool_calls"))
    {
        response
            .message()
            .and_then(|message| serde_json::to_string(&message).ok())
    } else {
        None
    };
    let structured_output = if let Some(name) = output_tool {
        let mut calls = response.tool_calls();
        calls
            .next()
            .filter(|call| {
                calls.next().is_none()
                    && call.function.name.as_str() == name
                    && call.function.invalid_arguments.is_none()
                    && response.unfinished_calls().next().is_none()
            })
            .map(|call| Value::Object(call.function.arguments.clone()))
    } else if expects_json {
        serde_json::from_str(&text).ok()
    } else {
        None
    };
    let reported_cost = openrouter_cost(&response);
    let usage = Usage {
        input_tokens: response.usage.input_tokens.unwrap_or_default(),
        output_tokens: response.usage.output_tokens.unwrap_or_default(),
        cache_read_tokens: response.usage.cached_input_tokens.unwrap_or_default(),
        cache_write_tokens: response
            .usage
            .cache_creation_input_tokens
            .unwrap_or_default(),
        reasoning_tokens: response.usage.reasoning_tokens.unwrap_or_default(),
        requests: 1,
        tool_calls: 0,
        token_quality: match (response.usage.input_tokens, response.usage.output_tokens) {
            (Some(_), Some(_)) => UsageQuality::Exact,
            (Some(_), None) | (None, Some(_)) => UsageQuality::Partial,
            (None, None) => UsageQuality::Unknown,
        },
        cost: reported_cost.unwrap_or_default(),
        cost_quality: if reported_cost.is_some() {
            UsageQuality::Exact
        } else {
            UsageQuality::Unknown
        },
    };
    Completion {
        text,
        structured_output,
        usage,
        finish_reason: finish_reason.map(str::to_owned),
        output_retry_assistant,
    }
}

fn openrouter_cost(response: &CompletionResponse) -> Option<f64> {
    if response.provider() != wire::OPENROUTER.name {
        return None;
    }
    ["/usage/cost", "/usage/cost_details/upstream_inference_cost"]
        .into_iter()
        .filter_map(|path| response.raw.pointer(path))
        .find_map(|value| {
            value
                .as_f64()
                .or_else(|| value.as_str()?.parse().ok())
                .filter(|cost| cost.is_finite() && *cost >= 0.0)
        })
}

fn provider_error(error: ProviderError) -> InferenceError {
    // Provider diagnostics can contain prompts, return values, URLs and credentials.
    // The transport's raw payload must stay out of public errors and logs.
    match error {
        ProviderError::Truncated => InferenceError::Protocol("The provider stream ended early"),
        ProviderError::Json(_) | ProviderError::Response(_) => {
            InferenceError::Protocol("The provider returned an invalid response")
        }
        ProviderError::InvalidAuthentication(_) => {
            InferenceError::Provider("The provider rejected the credential")
        }
        ProviderError::Request(_) | ProviderError::UnsupportedOption(_) => {
            InferenceError::InvalidRequest("The provider cannot encode the requested parameters")
        }
        _ => InferenceError::Provider("The provider inference failed"),
    }
}

#[cfg(test)]
#[path = "tests/rig/mod.rs"]
mod tests;
