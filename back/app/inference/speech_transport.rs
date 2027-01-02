use super::adapters;
use crate::app::llm::provider_resources;
use crate::app::inference::contracts::InferenceError;
use serde_json::Value;
use url::Url;

pub(crate) use galaris_app_inference::synthesis::{Options, SpeechWire};
use galaris_app_inference::synthesis::{Synthesis, failed};

pub(super) struct SpeechDriver {
    endpoint: Url,
    credential: String,
    model: String,
    voice: Option<String>,
    wire: &'static dyn SpeechWire,
}

pub(super) struct Speech {
    pub bytes: Vec<u8>,
    pub request_id: Option<String>,
    pub model: String,
}

impl SpeechDriver {
    pub fn new(
        base: &str,
        provider_type: &str,
        code: Option<&str>,
        model: &str,
        resource_type: &str,
        config: &Value,
        credential: String,
    ) -> Result<Self, InferenceError> {
        if credential.is_empty() {
            return Err(InferenceError::Unavailable(
                "The speech provider requires an API key.",
            ));
        }
        let mut providers = adapters::audio_profile(code, base, provider_type).peekable();
        if providers.peek().is_some_and(|p| p.pcm_only) {
            return Err(InferenceError::Unavailable(
                "This provider offers PCM speech rather than MP3 audio.",
            ));
        }
        let wire = providers
            .find_map(|adapter| adapter.speech)
            .or_else(|| {
                (provider_type == "openai_compatible").then_some(crate::modules::COMPATIBLE_SPEECH)
            })
            .ok_or(InferenceError::Unavailable(
                "The provider has no MP3 speech adapter.",
            ))?;
        let voice = (resource_type == "voice")
            .then(|| {
                model
                    .trim()
                    .strip_prefix("voice:")
                    .unwrap_or(model.trim())
                    .to_owned()
            })
            .filter(|voice| !voice.is_empty() && !voice.chars().any(char::is_control));
        let base = wire.endpoint(base, config)?;
        let endpoint = provider_resources::safe_endpoint(&base)
            .map_err(|_| InferenceError::Unavailable("Invalid speech endpoint."))?;
        wire.validate(resource_type, voice.as_deref())?;
        Ok(Self {
            endpoint,
            credential,
            model: model.trim().to_owned(),
            voice,
            wire,
        })
    }

    pub async fn run(self, input: String) -> Result<Speech, InferenceError> {
        self.run_localized(input, String::new()).await
    }

    pub async fn run_localized(
        self,
        input: String,
        language: String,
    ) -> Result<Speech, InferenceError> {
        self.render(
            input,
            Options {
                language: &language,
                ..Default::default()
            },
            0.0,
        )
        .await
    }

    pub(super) async fn render(
        self,
        input: String,
        options: Options<'_>,
        pitch: f64,
    ) -> Result<Speech, InferenceError> {
        let (request, model) = self
            .wire
            .encode(Synthesis {
                client: provider_resources::client().map_err(|_| failed())?,
                endpoint: self.endpoint,
                credential: self.credential,
                model: self.model,
                voice: self.voice,
                input,
                options,
                pitch,
            })
            .await?;
        let response = request.send().await.map_err(|_| failed())?;
        if !response.status().is_success() {
            return Err(failed().into());
        }
        let request_id = ["x-request-id", "request-id"].into_iter().find_map(|name| {
            response
                .headers()
                .get(name)?
                .to_str()
                .ok()
                .filter(|id| id.chars().count() <= 300 && !id.is_empty())
                .map(str::to_owned)
        });
        let bytes = self.wire.decode(response).await?;
        if !(bytes.starts_with(b"ID3")
            || matches!(bytes.as_slice(),[0xff,flags,..] if flags&0xe0==0xe0))
        {
            return Err(InferenceError::InvalidOutput(
                "The speech provider returned no MP3 audio.",
            ));
        }
        Ok(Speech {
            bytes,
            model,
            request_id,
        })
    }
}

#[cfg(test)]
#[path = "tests/speech_transport/mod.rs"]
mod tests;
