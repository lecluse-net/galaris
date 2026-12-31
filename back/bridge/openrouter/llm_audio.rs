use crate::app::inference::contracts::InferenceError;
use crate::app::inference::audio_transport::{Dictation, TranscriptionWire, authorized, extend};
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
        let Dictation {
            bytes,
            format,
            language,
        } = input;
        let mut body = json!({"model":model,"input_audio":{"data":STANDARD.encode(bytes),"format":format.extension()}});
        if !language.is_empty() {
            body["language"] = json!(language);
        }

        Ok((authorized(client, endpoint, credential).json(&body), model))
    }
}
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::json;
