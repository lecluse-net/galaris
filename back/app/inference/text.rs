//! Text transport settings provided by adapters at composition time.
use rig_core::providers::openai::wire;
use galaris_app_llm::definitions::ManagedProvider;
use rig_core::{
    completion::CompletionRequest,
    providers::openai::{OpenAIConfig, responses_api::wire::Responses},
};
use serde_json::{Map, Value};

impl PartialEq for ManagedTransport {
    fn eq(&self, other: &Self) -> bool {
        self.provider == other.provider
    }
}
impl Eq for ManagedTransport {}
#[derive(Debug)]
pub struct ManagedTransport {
    pub provider: &'static ManagedProvider,
    pub connect: fn(
        &str,
        String,
        String,
        rig_reqwest::ReqwestClient,
    ) -> (
        rig_core::DynModel<rig_core::operation::Completion>,
        rig_core::providers::openai::wire::Chat,
    ),
    pub adapt_chat: fn(
        &mut rig_core::completion::CompletionRequest,
        &mut serde_json::Map<String, serde_json::Value>,
    ) -> Result<(), &'static str>,
    pub embedding_base: fn(&str) -> String,
}

pub type Controls = Map<String, Value>;

/// A dialect can handle the entire request or customize individual steps of
/// the shared Chat/Responses encoding. The default keeps Rig's behavior.
pub struct TextOptions {
    pub compact: fn(&mut Controls),
    pub keep_path: bool,
    pub base: Option<fn(&str) -> String>,
    pub configure: fn(OpenAIConfig) -> OpenAIConfig,
    pub admitted_vision: Option<fn(Responses) -> Responses>,
    pub image_input: bool,
    pub parallel_tools: bool,
    pub chat_fallback: bool,
    pub reasoning: fn(Option<&str>) -> RawReasoningPolicy,
    pub prepare:
        fn(Option<&str>, bool, &mut CompletionRequest, &mut Controls) -> Result<bool, &'static str>,
    pub control: fn(&mut CompletionRequest, bool, &str, &Value) -> Result<bool, &'static str>,
    pub before_sampling: fn(Option<&str>, bool, &mut CompletionRequest),
    pub after_sampling: fn(&mut CompletionRequest),
    pub fixed_generation: bool,
    pub deep_controls: fn(&mut Controls),
    pub published_limit: bool,
    pub own_sampling: bool,
    pub finish: fn(Option<&str>, bool, CompletionRequest) -> CompletionRequest,
    pub strip_items: bool,
    pub omit_store: bool,
}

impl Default for TextOptions {
    fn default() -> Self {
        Self {
            compact: |_| {},
            keep_path: false,
            base: None,
            configure: |config| config,
            admitted_vision: None,
            image_input: false,
            parallel_tools: false,
            chat_fallback: false,
            reasoning: |_| RawReasoningPolicy::Strict,
            prepare: |_, _, _, _| Ok(false),
            control: |_, _, _, _| Ok(false),
            before_sampling: |_, _, _| {},
            after_sampling: |_| {},
            fixed_generation: false,
            deep_controls: |_| {},
            published_limit: false,
            own_sampling: false,
            finish: |_, _, request| request,
            strip_items: false,
            omit_store: false,
        }
    }
}

pub const CUSTOM: wire::Dialect =
    wire::Dialect::gateway("openai-compatible", "", "OPENAI_API_KEY");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RigProtocol {
    Anthropic,
    OpenAiChat,
    OpenAiResponses,
    Codex {
        priority: bool,
    },
    ManagedChat(&'static ManagedTransport),
    Compatible {
        dialect: &'static wire::Dialect,
        responses: bool,
    },
}

/// Interpret an effort only after selecting the configured provider and model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RawReasoningPolicy {
    Strict,
    DefaultAlias,
    Omit,
}

impl RigProtocol {
    pub fn allows_empty_key(self) -> bool {
        matches!(self, Self::ManagedChat(_))
            || matches!(self, Self::Compatible { dialect, .. } if dialect == &CUSTOM)
    }
}
