//! Contracts for the provider implementations registered at server composition.
use super::rig::RigProtocol;
use crate::app::llm::provider_catalog::{self, PROFILES};
use rig_core::completion::CompletionResponse;
pub(crate) use galaris_app_inference::text::{ManagedTransport, TextOptions};

pub(crate) fn managed(kind: &str, code: Option<&str>) -> Option<&'static ManagedTransport> {
    let provider = provider_catalog::managed_connection(kind, code)?;
    crate::modules::MANAGED_LLM_TRANSPORTS
        .iter()
        .copied()
        .find(|t| t.provider == provider)
}

pub(crate) use galaris_app_inference::adapters::Adapter;

pub(crate) struct Registration {
    pub adapter: &'static Adapter,
    pub decision: Option<crate::bridge::systemone::Protocol>,
    pub embeddings: Option<super::embedding::Factory>,
}

pub(crate) fn registration(code: Option<&str>) -> Option<&'static Registration> {
    let code = code?;
    crate::modules::LLM_ADAPTERS.iter()
        .find(|(name, _)| *name == code)
        .map(|(_, registration)| registration)
}

pub(crate) fn by_code(code: Option<&str>) -> &'static Adapter {
    registration(code).map_or(&Adapter::DEFAULT, |entry| entry.adapter)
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
