use crate::app::inference::contracts::InferenceError;
use crate::app::inference::speech_transport::{SpeechWire, Synthesis, path};
pub(crate) struct Playback;
#[async_trait::async_trait]
impl SpeechWire for Playback {
    fn validate(&self, _: &str, _: Option<&str>) -> Result<(), InferenceError> {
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
            mut endpoint,
            voice,
            mut model,
            ..
        } = request;

        let speed = options.speed.unwrap_or(1.0);
        path(&mut endpoint, &["audio", "speech"])?;
        let voice = if let Some(voice) = voice {
            model = "gpt-4o-mini-tts".into();
            voice
        } else {
            "alloy".into()
        };
        let voice = if options.voice.is_empty() {
            &voice
        } else {
            options.voice
        };
        if !options.model.is_empty() {
            model = options.model.to_owned();
        }
        let request = client.post(endpoint).bearer_auth(&credential).json(&json!({
            "model":model,"voice":voice,"input":input,"response_format":"mp3","speed":speed,
        }));
        Ok((request.header("Accept", "audio/mpeg"), model))
    }
}
use crate::app::inference::audio_transport::{
    Dictation, TranscriptionWire, authorized, extend, multipart,
};
pub(crate) struct Transcribe;
#[async_trait::async_trait]
impl TranscriptionWire for Transcribe {
    async fn encode(
        &self,
        client: &reqwest::Client,
        mut endpoint: url::Url,
        credential: &str,
        model: String,
        input: Dictation,
    ) -> Result<(reqwest::RequestBuilder, String), InferenceError> {
        extend(&mut endpoint, &["audio", "transcriptions"])?;
        let request = authorized(client, endpoint, credential);
        Ok((
            multipart(request, &model, input, "model", "language")?,
            model,
        ))
    }
}
use serde_json::json;
