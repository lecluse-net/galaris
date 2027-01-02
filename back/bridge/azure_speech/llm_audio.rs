use galaris_app_inference::error::WireError;
use galaris_app_inference::synthesis::{SpeechWire, Synthesis, failed, path};
pub(crate) struct Playback;
#[async_trait::async_trait]
impl SpeechWire for Playback {
    fn endpoint(&self, base: &str, config: &serde_json::Value) -> Result<String, WireError> {
        super::endpoint(base, config).ok_or(WireError::Unavailable(
            "A valid Azure Speech region is required.",
        ))
    }
    async fn encode(
        &self,
        request: Synthesis<'_>,
    ) -> Result<(reqwest::RequestBuilder, String), WireError> {
        let Synthesis {
            client,
            credential,
            input,
            options,
            mut endpoint,
            voice,
            model,
            pitch,
            ..
        } = request;
        let language = options.language.trim();
        let speed = options.speed.unwrap_or(1.0);
        let voice = voice.ok_or_else(failed)?;
        path(&mut endpoint, &["v1"])?;
        let body = super::ssml(
            &voice,
            &input,
            super::SpeechOptions {
                language,
                voice: options.voice,
                speed,
                pitch,
            },
        )
        .ok_or_else(failed)?;
        let request = client
            .post(endpoint)
            .header("Ocp-Apim-Subscription-Key", &credential)
            .header("Content-Type", "application/ssml+xml")
            .header(
                "X-Microsoft-OutputFormat",
                "audio-24khz-48kbitrate-mono-mp3",
            )
            .header("User-Agent", "Galaris")
            .body(body);
        Ok((request.header("Accept", "audio/mpeg"), model))
    }
}
