//! Paid provider requests are never automatically repeated.

use serde_json::Value;
use url::Url;

use super::contracts::{self, ArtifactSource, ExchangeError};
use crate::{app::llm::provider_resources, core::events::Reply};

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

pub(crate) struct Transport {
    client: reqwest::Client,
    base: Url,
    credential: String,
}

impl Transport {
    pub(crate) fn new(base: &str, credential: String) -> Result<Self, ExchangeError> {
        let base =
            provider_resources::safe_endpoint(base).map_err(|_| ExchangeError::InvalidRequest)?;
        let client = provider_resources::client().map_err(|_| ExchangeError::Unavailable)?;
        Ok(Self {
            client,
            base,
            credential,
        })
    }

    pub(crate) async fn json(
        &self,
        path: &[&str],
        query: &[(&str, &str)],
        body: Option<Value>,
    ) -> Result<Value, ExchangeError> {
        let post = body.is_some();
        let reply = self
            .request(path, query, body, false, "application/json")
            .await?;
        provider_resources::read_json(reply).await.map_err(|_| {
            if post {
                ExchangeError::UncertainSubmission
            } else {
                ExchangeError::Unavailable
            }
        })
    }

    pub(crate) async fn binary(
        &self,
        path: &[&str],
        query: &[(&str, &str)],
        body: Option<Value>,
        xi: bool,
        accept: &str,
    ) -> Result<Vec<u8>, ExchangeError> {
        let post = body.is_some();
        let response = self.request(path, query, body, xi, accept).await?;
        read_body(response)
            .await
            .map_err(|error| match (post, error) {
                (true, ExchangeError::Unavailable) => ExchangeError::UncertainSubmission,
                _ => error,
            })
    }

    async fn request(
        &self,
        path: &[&str],
        query: &[(&str, &str)],
        body: Option<Value>,
        xi: bool,
        accept: &str,
    ) -> Result<reqwest::Response, ExchangeError> {
        let mut endpoint = self.base.clone();
        if path
            .iter()
            .any(|segment| *segment == "." || *segment == ".." || segment.is_empty())
        {
            return Err(ExchangeError::InvalidRequest);
        }
        endpoint
            .path_segments_mut()
            .map_err(|_| ExchangeError::InvalidRequest)?
            .pop_if_empty()
            .extend(path.iter().copied());
        if !query.is_empty() {
            endpoint
                .query_pairs_mut()
                .extend_pairs(query.iter().copied());
        }
        let post = body.is_some();
        let request = if let Some(body) = body {
            self.client.post(endpoint).json(&body)
        } else {
            self.client.get(endpoint)
        };
        let request = if self.credential.trim().is_empty() {
            request
        } else if xi {
            request.header("xi-api-key", &self.credential)
        } else {
            request.bearer_auth(&self.credential)
        };
        let response = request
            .header("Accept", accept)
            .send()
            .await
            .map_err(|_| {
                if post {
                    ExchangeError::UncertainSubmission
                } else {
                    ExchangeError::Unavailable
                }
            })?;
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        if status.is_client_error() && !matches!(status.as_u16(), 408 | 409 | 425 | 429) {
            return Err(ExchangeError::Rejected);
        }
        Err(if post {
            ExchangeError::UncertainSubmission
        } else {
            ExchangeError::Unavailable
        })
    }
}

pub(crate) async fn read_body(mut response: reqwest::Response) -> Result<Vec<u8>, ExchangeError> {
    let mut buffer = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| ExchangeError::Unavailable)?
    {
        buffer
            .try_reserve(chunk.len())
            .map_err(|_| ExchangeError::Unavailable)?;
        buffer.extend_from_slice(&chunk);
    }
    Ok(buffer)
}

pub(crate) fn identifier(raw: &Value) -> Option<&str> {
    // The provider task id is a URL query value and lives in JSONB. It is
    // distinct from the varchar(255) track id of an output receipt.
    raw.as_str()
        .filter(|id| !id.is_empty() && !id.contains('\0'))
}

pub(crate) fn cost(value: &Value) -> Option<f64> {
    value.as_f64().filter(|n| n.is_finite() && *n >= 0.0)
}

pub(crate) fn public_artifact(value: &Value) -> Result<ArtifactSource, ExchangeError> {
    let url = Url::parse(value.as_str().ok_or(ExchangeError::InvalidOutput)?)
        .map_err(|_| ExchangeError::InvalidOutput)?;
    super::download::validate(&url)?;
    Ok(ArtifactSource::PublicUrl(url))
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
