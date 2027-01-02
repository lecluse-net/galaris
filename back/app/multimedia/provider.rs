//! Paid provider requests are never automatically repeated.

use serde_json::Value;

use super::contracts::{self, ExchangeError};
use crate::core::events::Reply;
pub(crate) use galaris_app_multimedia::transport::{Transport, cost, identifier};

type Exchange<'a> = Reply<'a, Result<contracts::Observation, ExchangeError>>;
type Submit = for<'a> fn(&'a Transport, &'a contracts::Request) -> Exchange<'a>;

pub(crate) struct Adapters {
    pub openrouter: Submit,
    pub elevenlabs: Submit,
    pub suno: for<'a> fn(&'a Transport, &'a contracts::Request, &'a str) -> Exchange<'a>,
    pub suno_poll: for<'a> fn(&'a Transport, &'a str) -> Exchange<'a>,
    pub suno_model: fn(&str) -> bool,
}

pub(crate) static ADAPTERS: std::sync::OnceLock<Adapters> = std::sync::OnceLock::new();

fn adapters() -> &'static Adapters {
    #[cfg(test)]
    crate::bind_domain_adapters();
    ADAPTERS.get().expect("Multimedia provider bindings")
}

// Model restrictions imposed by each media adapter in addition to the
// operation/provider pair already checked by specialist::select_in.
pub(crate) fn supported_model(operation: &str, provider: &str, model: &str) -> bool {
    match (operation, provider) {
        ("audio_listen" | "video_read", code) => {
            super::analysis_transport::Driver::for_provider(code).is_some()
        }
        ("music_generate", "openrouter") => !model.is_empty(),
        ("music_generate", "elevenlabs") => model.starts_with("music_"),
        ("music_generate", "sunoapi") => (adapters().suno_model)(model),
        ("sound_generate", "sunoapi") => model
            .strip_prefix("sound:")
            .is_some_and(adapters().suno_model),
        ("sound_generate", "elevenlabs") => model.starts_with("eleven_text_to_sound"),
        _ => false,
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Provider {
    OpenRouter,
    SunoApi,
    ElevenLabs,
}

impl Provider {
    pub(crate) fn from_code(code: &str) -> Option<Self> {
        match code {
            "openrouter" => Some(Self::OpenRouter),
            "sunoapi" => Some(Self::SunoApi),
            "elevenlabs" => Some(Self::ElevenLabs),
            _ => None,
        }
    }

    pub(crate) async fn submit(
        self,
        transport: &Transport,
        input: &contracts::Request,
        callback: &str,
    ) -> Result<contracts::Observation, ExchangeError> {
        if !input.valid() {
            return Err(ExchangeError::InvalidRequest);
        }
        match self {
            Self::OpenRouter => (adapters().openrouter)(transport, input).await,
            Self::SunoApi => (adapters().suno)(transport, input, callback).await,
            Self::ElevenLabs => (adapters().elevenlabs)(transport, input).await,
        }
    }

    pub(crate) async fn poll(
        self,
        transport: &Transport,
        input: &contracts::Request,
        external_id: &str,
    ) -> Result<contracts::Observation, ExchangeError> {
        if !input.valid() || identifier(&Value::String(external_id.to_owned())).is_none() {
            return Err(ExchangeError::InvalidRequest);
        }
        match self {
            Self::SunoApi => (adapters().suno_poll)(transport, external_id).await,
            Self::OpenRouter | Self::ElevenLabs => Err(ExchangeError::InvalidRequest),
        }
    }
}

#[cfg(test)]
#[path = "tests/provider/mod.rs"]
mod tests;
