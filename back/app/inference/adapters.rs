//! Contracts for the provider implementations registered at server composition.
use crate::app::inference::rig::{RawReasoningPolicy, RigProtocol};
use crate::app::llm::provider_catalog::{self, PROFILES};
use rig_core::{
    completion::{CompletionRequest, CompletionResponse},
    providers::openai::{OpenAIConfig, responses_api::wire::Responses},
};
use serde_json::{Map, Value};

impl PartialEq for ManagedTransport {
    fn eq(&self, other: &Self) -> bool {
        self.provider == other.provider
    }
}
impl Eq for ManagedTransport {}

pub(crate) fn managed(kind: &str, code: Option<&str>) -> Option<&'static ManagedTransport> {
    let provider = provider_catalog::managed_connection(kind, code)?;
    crate::modules::MANAGED_LLM_TRANSPORTS
        .iter()
        .copied()
        .find(|t| t.provider == provider)
}

#[derive(Debug)]
pub(crate) struct ManagedTransport {
    pub provider: &'static provider_catalog::ManagedProvider,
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

pub(crate) struct Adapter {
    pub embedding_match: fn(&str) -> bool,
    pub decision: Option<crate::bridge::systemone::Protocol>,
    pub embeddings: Option<crate::app::inference::embedding::Factory>,
    pub speech: Option<&'static dyn crate::app::inference::speech_transport::SpeechWire>,
    pub transcription:
        Option<&'static dyn crate::app::inference::audio_transport::TranscriptionWire>,
    pub custom_audio: bool,
    pub pcm_only: bool,
    pub protocol: Option<RigProtocol>,
    pub text: fn(bool) -> TextOptions,
    pub reported_cost: fn(&CompletionResponse) -> Option<f64>,
    pub specialties: &'static [&'static str],
    pub embedding_base: fn(&str) -> std::borrow::Cow<'_, str>,
}

impl Adapter {
    pub const DEFAULT: Self = Self {
        embedding_match: |_| false,
        decision: None,
        embeddings: None,
        speech: None,
        transcription: None,
        custom_audio: false,
        pcm_only: false,
        protocol: None,
        text: |_| TextOptions::default(),
        reported_cost: |_| None,
        specialties: &[],
        embedding_base: |base| std::borrow::Cow::Borrowed(base),
    };
}

pub(crate) type Controls = Map<String, Value>;

/// A dialect can handle the entire request or customize individual steps of
/// the shared Chat/Responses encoding. The default keeps Rig's behavior.
pub(crate) struct TextOptions {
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

pub(crate) fn by_code(code: Option<&str>) -> &'static Adapter {
    code.and_then(|code| {
        crate::modules::LLM_ADAPTERS
            .iter()
            .find(|(name, _)| *name == code)
            .map(|(_, adapter)| *adapter)
    })
    .unwrap_or(&Adapter::DEFAULT)
}

pub(crate) fn text_options(protocol: RigProtocol) -> TextOptions {
    if let RigProtocol::Codex { priority } = protocol {
        return (by_code(Some(crate::modules::SUBSCRIPTION.code)).text)(priority);
    }
    PROFILES
        .iter()
        .find_map(|profile| {
            let mode = match (by_code(Some(profile.code)).protocol?, protocol) {
                (
                    RigProtocol::Compatible {
                        dialect: registered,
                        ..
                    },
                    RigProtocol::Compatible { dialect, responses },
                ) if registered == dialect => responses,
                (RigProtocol::OpenAiResponses, RigProtocol::OpenAiChat) => false,
                (registered, requested) if registered == requested => {
                    requested == RigProtocol::OpenAiResponses
                }
                _ => return None,
            };
            Some((by_code(Some(profile.code)).text)(mode))
        })
        .unwrap_or_default()
}

pub(crate) fn reported_cost(response: &CompletionResponse) -> Option<f64> {
    PROFILES
        .iter()
        .find_map(|profile| (by_code(Some(profile.code)).reported_cost)(response))
}

pub(crate) static CHAT_FALLBACK: std::sync::LazyLock<Vec<&str>> = std::sync::LazyLock::new(|| {
    PROFILES
        .iter()
        .filter(|p| (by_code(Some(p.code)).text)(true).chat_fallback)
        .map(|p| p.code)
        .collect()
});

pub(crate) fn audio_profile(
    code: Option<&str>,
    base: &str,
    kind: &str,
) -> impl Iterator<Item = &'static Adapter> {
    let selected = code
        .and_then(provider_catalog::by_code)
        .or_else(|| provider_catalog::by_endpoint(base));
    let custom = PROFILES
        .iter()
        .copied()
        .find(|p| p.provider_type == kind && by_code(Some(p.code)).custom_audio);
    selected
        .into_iter()
        .chain(custom)
        .map(|p| by_code(Some(p.code)))
}
