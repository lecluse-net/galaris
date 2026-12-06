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
    streaming::{Item, PartKind, StreamEvent},
};
use rig_reqwest::ReqwestClient;
use serde_json::Value;
use url::Url;
use uuid::Uuid;

use crate::app::agent::contracts::{
    AIMessage, Completion, DriverEvent, DriverStream, InferenceDriver, InferenceError,
    InferenceRequest, MessageType, Output, PromptRole, StreamMode, Usage, UsageQuality,
};
use crate::app::agent::inference::InferenceFacade;
use crate::bridge::codex::{CodexSession, is_pinned_endpoint};

mod generation_capacity;
mod image;
mod partial_usage;
mod physical_call;
mod retry_history;
mod structured_tools;
mod tool_name;

pub(crate) use image::{MAX_RIG_IMAGE_BYTES, RigImage};
use physical_call::PhysicalEvidence;
pub(crate) use physical_call::PhysicalRigCall;
use structured_tools::{needs_relaxed_tool, project_openai_schema};

const CUSTOM: wire::Dialect = wire::Dialect::gateway("openai-compatible", "", "OPENAI_API_KEY");
const GEMINI: wire::Dialect = wire::Dialect::gateway("gemini", "", "GEMINI_API_KEY");
const MAMMOUTH: wire::Dialect = wire::Dialect::gateway("mammouth", "", "MAMMOUTH_API_KEY");
const FIREWORKS: wire::Dialect = wire::Dialect::gateway("fireworks", "", "FIREWORKS_API_KEY");
const NVIDIA: wire::Dialect = wire::Dialect::gateway("nvidia", "", "NVIDIA_API_KEY");
const CEREBRAS: wire::Dialect = wire::Dialect::gateway("cerebras", "", "CEREBRAS_API_KEY");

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

impl RigProtocol {
    pub(crate) fn for_provider(
        provider_type: &str,
        catalog_code: Option<&str>,
    ) -> Result<Self, InferenceError> {
        if provider_type == "ollama" || catalog_code == Some("ollama") {
            return Ok(Self::Ollama);
        }
        if provider_type == "openai_codex" || catalog_code == Some("openai-codex") {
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
            Some("fireworks") => (&FIREWORKS, true),
            Some("groq") => (&wire::GROQ, true),
            Some("mistral") => (&wire::MISTRAL, false),
            Some("together") => (&wire::TOGETHER, false),
            Some("cerebras") => (&CEREBRAS, false),
            // Existing Gemini installations are configured with its /openai endpoint.
            Some("gemini") => (&GEMINI, false),
            Some("xai") => (&xai::DIALECT, true),
            Some("nvidia") => (&NVIDIA, true),
            Some("huggingface") => (&wire::HUGGINGFACE, true),
            Some("cohere") => (&wire::COHERE, false),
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
    relaxed_responses: Option<DynModel<RigCompletion>>,
    chat_wire: Option<wire::Chat>,
    perplexity_chat_wire: Option<wire::Chat>,
    protocol: RigProtocol,
}

impl RigDriver {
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
            relaxed_responses: relaxed_responses(&wire, &transport),
            model: Model::new(wire, transport).erase(),
            chat_wire: None,
            perplexity_chat_wire: None,
            protocol: RigProtocol::Codex { priority },
        })
    }

    pub(crate) fn new(settings: RigProviderSettings) -> Result<Self, InferenceError> {
        Self::build(settings, true)
    }

    /// Python's legacy proxy appends its protocol path to the saved endpoint
    /// even when the SDK's model policy was inferred from a catalog alias.
    pub(super) fn with_saved_endpoint(
        settings: RigProviderSettings,
    ) -> Result<Self, InferenceError> {
        Self::build(settings, false)
    }

    fn build(
        settings: RigProviderSettings,
        normalize_catalog_alias: bool,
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
        let mut relaxed = None;
        let mut chat_wire = None;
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
                    relaxed = relaxed_responses(&wire, &transport);
                    Model::new(wire, transport).erase()
                }
            }
            RigProtocol::Compatible { dialect, responses } => {
                let path = if responses {
                    dialect.quirks.responses.path
                } else {
                    dialect.quirks.completion_path
                };
                let base_url = if normalize_catalog_alias {
                    match (path.starts_with("/v1/"), base_url.strip_suffix("/v1")) {
                        (true, Some(root)) => root.to_owned(),
                        (false, None) if matches!(dialect.name, "mammouth" | "perplexity") => {
                            format!("{base_url}/v1")
                        }
                        _ => base_url.to_owned(),
                    }
                } else {
                    base_url.to_owned()
                };
                let mut config = OpenAIConfig::with_key(dialect, api_key).with_base_url(base_url);
                if !normalize_catalog_alias {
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
                    let model = config.connect(transport.clone()).responses(model);
                    relaxed = relaxed_responses(&model.wire, &transport);
                    model.erase()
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
            model,
            relaxed_responses: relaxed,
            chat_wire,
            perplexity_chat_wire,
            protocol,
        })
    }

    pub(crate) fn physical_call(&self) -> PhysicalRigCall<'_> {
        PhysicalRigCall::new(self, None, None)
    }

    pub(crate) fn physical_call_for(&self, call_id: Uuid) -> PhysicalRigCall<'_> {
        PhysicalRigCall::new(self, Some(call_id), None)
    }

    pub(crate) fn physical_image_call_for(
        &self,
        call_id: Uuid,
        image: RigImage,
    ) -> PhysicalRigCall<'_> {
        PhysicalRigCall::new(self, Some(call_id), Some(image))
    }

    pub(crate) fn supports_image_input(&self) -> bool {
        self.protocol == RigProtocol::OpenAiResponses
            && self.model.spec().is_some_and(|model| model.input.image)
    }

    /// Selects Chat explicitly. Its caller must admit and journal a new physical call.
    pub(crate) fn perplexity_chat(&self) -> Option<Self> {
        let wire = self.perplexity_chat_wire.clone()?;
        Some(Self {
            model: Model::new(wire.clone(), provider_transport().ok()?).erase(),
            relaxed_responses: None,
            chat_wire: Some(wire),
            perplexity_chat_wire: None,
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
        let request = InferenceFacade::request_for_driver(request)?;
        let relaxed = needs_relaxed_tool(&request.output);
        let completion = self.completion_request(request, None)?;
        let chat = self
            .chat_wire
            .as_ref()
            .filter(|wire| relaxed && wire.strict_tools)
            .map(|wire| {
                let mut wire = wire.clone();
                wire.strict_tools = false;
                Ok::<_, InferenceError>(Model::new(wire, provider_transport()?).erase())
            })
            .transpose()?;
        let model = chat
            .as_ref()
            .unwrap_or_else(|| self.responses_model(relaxed));
        model.check(&completion).map_err(|_| {
            InferenceError::InvalidRequest("The provider cannot encode the requested parameters")
        })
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
        image: Option<RigImage>,
    ) -> Result<CompletionRequest, InferenceError> {
        let codex = matches!(self.protocol, RigProtocol::Codex { .. });
        let output_limit = request.parameters.max_output_tokens.or_else(|| {
            if self.protocol == RigProtocol::OpenAiResponses {
                generation_capacity::published_default(
                    &request,
                    self.model.spec()?,
                    image.is_some(),
                )
            } else {
                None
            }
        });
        let is_correction = request
            .history
            .last()
            .is_some_and(|message| message.role == PromptRole::OutputRetryFeedback);
        if image.is_some() && !self.supports_image_input() {
            return Err(InferenceError::InvalidRequest(
                "The selected provider model does not support image input",
            ));
        }
        if image.is_some()
            && (!matches!(&request.output, Output::Text)
                || request.history.iter().any(|message| {
                    !matches!(message.role, PromptRole::User | PromptRole::Assistant)
                }))
        {
            return Err(InferenceError::InvalidRequest(
                "The provider image requires a plain text request",
            ));
        }
        let history = retry_history::encode(request.history)?;
        let mut completion = if is_correction {
            CompletionRequest::from(history)
        } else if let Some(image) = image {
            CompletionRequest::new(image.user_prompt(request.prompt)).messages(history)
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
                "The ChatGPT subscription requires a result tool for JSON output",
            ));
        }
        match request.output {
            Output::Text => {}
            Output::Json { name, mut schema } => {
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
            Output::ToolJson { name, mut schema } => {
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
            Output::Registered { .. } => {
                return Err(InferenceError::InvalidRequest(
                    "Resolve registered output through the inference facade.",
                ));
            }
            Output::Decision { .. } => {
                return Err(InferenceError::InvalidRequest(
                    "The model does not provide specialized decisions.",
                ));
            }
        }
        for (field, value) in request.parameters.additional {
            completion = match field.as_str() {
                "reasoning_effort" => completion.reasoning(reasoning(&value)?),
                "seed" if codex => completion,
                "seed" => completion.seed(value.as_u64().ok_or(InferenceError::InvalidRequest(
                    "The seed must be a non-negative integer",
                ))?),
                _ => {
                    return Err(InferenceError::InvalidRequest(
                        "The requested model parameter is unsupported",
                    ));
                }
            };
        }
        self.adapt_sampling(&mut completion);
        if matches!(self.protocol, RigProtocol::Compatible { dialect, responses: true }
            if dialect == &wire::DEEPSEEK)
            && self
                .model
                .id()
                .is_some_and(|model| model.starts_with("deepseek-v4-"))
            && completion.options.reasoning == Some(Reasoning::Off)
        {
            // Rig's typed DeepSeek mapping is Chat-only. Responses reads reasoning.effort.
            completion.options.reasoning = None;
            completion =
                completion.additional_params(serde_json::json!({"reasoning": {"effort": "none"}}));
        } else if let Some(effort) = self.compatible_responses_effort(completion.options.reasoning)
        {
            // Rig does not map typed reasoning options for these Responses dialects.
            completion.options.reasoning = None;
            completion =
                completion.additional_params(serde_json::json!({"reasoning": {"effort": effort}}));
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
                if matches!(dialect.name, "mammouth" | "openrouter" | "fireworks" | "xai"))
        {
            completion = completion.additional_params(serde_json::json!({"store": false}));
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
        if dialect == &wire::HUGGINGFACE || dialect == &FIREWORKS {
            // These routers own the model-specific restrictions for the selected upstream.
            return match reasoning {
                Reasoning::Off => Some("none"),
                Reasoning::Effort(Effort::XHigh) if dialect == &FIREWORKS => Some("max"),
                Reasoning::Effort(effort) => Some(effort.as_str()),
                _ => None,
            };
        }
        if dialect != &wire::GROQ
            || !matches!(
                self.model.id(),
                Some("openai/gpt-oss-20b" | "openai/gpt-oss-120b")
            )
        {
            return None;
        }
        match reasoning {
            Reasoning::Off | Reasoning::Effort(Effort::Minimal | Effort::Low) => Some("low"),
            Reasoning::Effort(Effort::Medium) => Some("medium"),
            Reasoning::Effort(Effort::High | Effort::XHigh | Effort::Max) => Some("high"),
            _ => None,
        }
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
        // DeepSeek V4 thinks by default, unlike DeepSeek Chat.
        let deepseek_thinking = matches!(self.protocol, RigProtocol::Compatible { dialect, .. }
            if dialect == &wire::DEEPSEEK)
            && self.model.id().is_some_and(|model| {
                model == "deepseek-reasoner"
                    || (model.starts_with("deepseek-v4-") && reasoning != Some(Reasoning::Off))
            });
        if openai_thinking || deepseek_thinking {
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
        || name.len() > 64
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
            #[allow(deprecated)]
            let _ = rustls::crypto::ring::default_provider().install_default();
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
    fn stream_physical_call(
        &self,
        request: InferenceRequest,
        evidence: Option<Arc<PhysicalEvidence>>,
        image: Option<RigImage>,
    ) -> DriverStream {
        let run_id = request.run_id;
        let stream_scope = evidence
            .as_ref()
            .and_then(|evidence| evidence.call_id)
            .unwrap_or(run_id);
        let protocol = self.protocol;
        let expects_json = matches!(request.output, Output::Json { .. });
        let relaxed = needs_relaxed_tool(&request.output);
        let output_tool: Option<Arc<str>> = match &request.output {
            Output::ToolJson { name, .. } => Some(Arc::from(name.as_str())),
            _ => None,
        };
        let reply = self.completion_request(request, image).and_then(|request| {
            let chat = if let Some((wire, name)) = self.chat_wire.as_ref().zip(output_tool.as_ref())
            {
                let mut wire = wire.clone();
                wire.strict_tools &= !relaxed;
                let transport =
                    tool_name::ToolNameFragments::new(provider_transport()?, name.clone());
                Some(Model::new(wire, transport).erase())
            } else {
                None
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
                                } if !reasoning.redacted && !reasoning.text.is_empty() => snapshot(
                                    AIMessage::thinking(reasoning.text.clone(), stream_id()),
                                ),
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
                        DriverEvent::Completed(completion(
                            response,
                            expects_json,
                            output_tool.as_deref(),
                        ))
                    });
                Some((result, None))
            }
        }))
    }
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
mod tests;
