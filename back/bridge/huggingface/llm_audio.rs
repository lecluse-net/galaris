use crate::app::inference::contracts::InferenceError;
use crate::app::inference::speech_transport::{SpeechWire, Synthesis};
pub(crate) struct Playback;
#[async_trait::async_trait]
impl SpeechWire for Playback {
    fn endpoint(&self, _: &str, _: &serde_json::Value) -> Result<String, InferenceError> {
        Ok(super::PROVIDER_PROFILE.base_url.to_owned())
    }
    fn validate(&self, kind: &str, _: Option<&str>) -> Result<(), InferenceError> {
        if kind != "model" {
            return Err(InferenceError::Unavailable(
                "Hugging Face speech requires a model resource.",
            ));
        }
        Ok(())
    }
    async fn encode(
        &self,
        request: Synthesis<'_>,
    ) -> Result<(reqwest::RequestBuilder, String), InferenceError> {
        let Synthesis {
            client,
            credential,
            input,
            options,
            mut model,
            ..
        } = request;
        let language = options.language.trim();
        let speed = options.speed.unwrap_or(1.0);
        let route = super::audio_route(&client, &credential, &model, "text-to-speech").await?;
        model = route.model;
        let mut body = json!({
            "model":model,"input":input,"response_format":"mp3","speed":speed,
        });
        if !language.is_empty() {
            body["language"] = json!(primary_language(language));
        }
        let request = client
            .post(route.endpoint)
            .bearer_auth(&credential)
            .json(&body);
        Ok((request.header("Accept", "audio/mpeg"), model))
    }
}
use crate::app::inference::audio_transport::primary_language;
use crate::app::inference::audio_transport::{Dictation, TranscriptionWire, authorized, multipart};
pub(crate) struct Transcribe;
#[async_trait::async_trait]
impl TranscriptionWire for Transcribe {
    fn base<'a>(&self, _: &'a str) -> &'a str {
        super::PROVIDER_PROFILE.base_url
    }
    async fn encode(
        &self,
        client: &reqwest::Client,
        _: url::Url,
        credential: &str,
        model: String,
        input: Dictation,
    ) -> Result<(reqwest::RequestBuilder, String), InferenceError> {
        let route =
            super::audio_route(client, credential, &model, "automatic-speech-recognition").await?;
        let request = authorized(client, route.endpoint, credential);
        let request = if !route.native {
            multipart(request, &route.model, input, "model", "language")?
        } else if input.language.is_empty() {
            request
                .header("Content-Type", input.format.mime())
                .body(input.bytes)
        } else {
            request.json(&json!({"inputs":STANDARD.encode(input.bytes),
        "parameters":{"generation_parameters":{"language":input.language}}}))
        };
        Ok((request, route.model))
    }
}
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::json;
