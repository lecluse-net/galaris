use super::error::WireError;
use serde_json::Value;
use url::Url;

#[derive(Default)]
pub struct Options<'a> {
    pub voice: &'a str,
    pub language: &'a str,
    pub model: &'a str,
    pub speed: Option<f64>,
    pub stability: Option<f64>,
    pub similarity_boost: Option<f64>,
    pub style: Option<f64>,
    pub use_speaker_boost: Option<bool>,
}

pub struct Synthesis<'a> {
    pub client: reqwest::Client,
    pub endpoint: Url,
    pub credential: String,
    pub model: String,
    pub voice: Option<String>,
    pub input: String,
    pub options: Options<'a>,
    pub pitch: f64,
}

#[async_trait::async_trait]
pub trait SpeechWire: std::any::Any + Sync + Send {
    fn endpoint(&self, base: &str, _: &Value) -> Result<String, WireError> {
        Ok(base.to_owned())
    }
    fn validate(&self, _: &str, voice: Option<&str>) -> Result<(), WireError> {
        if voice.is_none() {
            return Err(WireError::Unavailable(
                "The selected provider requires a configured voice resource.",
            ));
        }
        Ok(())
    }
    async fn encode(
        &self,
        input: Synthesis<'_>,
    ) -> Result<(reqwest::RequestBuilder, String), WireError>;
    async fn decode(&self, mut response: reqwest::Response) -> Result<Vec<u8>, WireError> {
        let mut content = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| failed())? {
            content.try_reserve(chunk.len()).map_err(|_| failed())?;
            content.extend_from_slice(&chunk);
        }
        Ok(content)
    }
}

pub fn path(url: &mut Url, segments: &[&str]) -> Result<(), WireError> {
    url.path_segments_mut()
        .map_err(|_| failed())?
        .pop_if_empty()
        .extend(segments.iter().copied());
    Ok(())
}

pub fn failed() -> WireError {
    WireError::Provider("The speech provider did not return usable audio.")
}
