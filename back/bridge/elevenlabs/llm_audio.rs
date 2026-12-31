use crate::app::inference::contracts::InferenceError;
use crate::app::inference::speech_transport::{SpeechWire, Synthesis, failed};
pub(crate) struct Playback;
#[async_trait::async_trait]
impl SpeechWire for Playback {
    async fn encode(
        &self,
        request: Synthesis<'_>,
    ) -> Result<(reqwest::RequestBuilder, String), InferenceError> {
        let Synthesis {
            client,
            credential,
            input,
            options,
            mut endpoint,
            voice,
            ..
        } = request;

        let voice = voice.ok_or_else(failed)?;
        let options = super::speech::Options {
            voice: options.voice,
            language: options.language,
            model: options.model,
            speed: options.speed,
            stability: options.stability,
            similarity_boost: options.similarity_boost,
            style: options.style,
            use_speaker_boost: options.use_speaker_boost,
        };
        let (selected, body) = options
            .synthesis(&mut endpoint, &voice, &input)
            .ok_or_else(failed)?;
        let model = selected;
        let request = client
            .post(endpoint)
            .header("xi-api-key", &credential)
            .json(&body);
        Ok((request.header("Accept", "audio/mpeg"), model))
    }
}
use crate::app::inference::audio_transport::{Dictation, TranscriptionWire, extend, multipart};
pub(crate) struct Transcribe;
#[async_trait::async_trait]
impl TranscriptionWire for Transcribe {
    fn receipt_headers(&self) -> [&'static str; 2] {
        ["request-id", "x-request-id"]
    }
    async fn encode(
        &self,
        client: &reqwest::Client,
        mut endpoint: url::Url,
        credential: &str,
        model: String,
        input: Dictation,
    ) -> Result<(reqwest::RequestBuilder, String), InferenceError> {
        extend(&mut endpoint, &["speech-to-text"])?;
        let model = model.strip_suffix("_realtime").unwrap_or(&model).to_owned();
        let mut input = input;
        input.language = super::speech::language(&input.language);
        let mut request = client.post(endpoint);
        if !credential.is_empty() {
            request = request.header("xi-api-key", credential);
        }
        Ok((
            multipart(request, &model, input, "model_id", "language_code")?,
            model,
        ))
    }
}
