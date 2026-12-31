//! Binary input parts for specialist analysis, independent of file permissions.
//! Only File Share's already materialized, probed contents may cross this boundary.
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};

use super::{
    contracts::{ExchangeError, Operation, Request},
    provider::{Transport, cost},
};

pub(crate) enum DescriptionInput {
    Text(String),
    Image(String, Vec<u8>),
    Document(String, String, Vec<u8>),
    Speech(Vec<u8>),
}

/// One private, already admitted call. Data is supplied by the owning
/// resource adapter, never by asking the remote provider to dereference it.
pub(crate) async fn describe(
    model: crate::app::inference::model_admission::specialist::Model,
    input: DescriptionInput,
    instruction: String,
) -> Result<(String, Option<f64>), crate::app::inference::contracts::InferenceError> {
    use crate::app::inference::contracts::InferenceError;
    let unavailable = || InferenceError::Unavailable("Media description unavailable.");
    let part = match input {
        DescriptionInput::Speech(bytes) => return model.transcribe(bytes, String::new()).await,
        DescriptionInput::Text(text) => json!(text),
        DescriptionInput::Image(media, bytes) => json!([{
            "type":"image_url","image_url":{"url":format!("data:{media};base64,{}", STANDARD.encode(bytes))}
        }]),
        DescriptionInput::Document(name, media, bytes) => json!([{
            "type":"file","file":{"filename":name,"file_data":format!("data:{media};base64,{}",STANDARD.encode(bytes))}
        }]),
    };
    let driver = Driver::for_provider(model.transport_code()).ok_or_else(unavailable)?;
    let transport = driver
        .transport(&model.binding.provider_base_url, model.credential)
        .map_err(|_| unavailable())?;
    let request = json!({"model":model.binding.model,"stream":false,"messages":[
        {"role":"system","content":instruction},{"role":"user","content":part}
    ]});
    let reply = transport
        .json(&["chat", "completions"], &[], Some(request))
        .await
        .map_err(|_| unavailable())?;
    let output = reply["choices"][0]["message"]["content"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(unavailable)?;
    Ok((output.to_owned(), cost(&reply["usage"]["cost"])))
}

#[derive(Clone, Copy)]
pub(crate) enum Driver {
    OpenRouter,
    Mammouth,
    OpenAi,
}

impl Driver {
    pub(crate) fn for_provider(code: &str) -> Option<Self> {
        match code {
            "openrouter" => Some(Self::OpenRouter),
            "mammouth" => Some(Self::Mammouth),
            "openai-api" | "openai" | "openai_compatible" => Some(Self::OpenAi),
            _ => None,
        }
    }

    pub(crate) fn transport(
        self,
        base: &str,
        credential: String,
    ) -> Result<Transport, ExchangeError> {
        let mut endpoint = base.trim_end_matches('/').to_owned();
        if matches!(self, Self::Mammouth) && !endpoint.ends_with("/v1") {
            endpoint.push_str("/v1");
        }
        Transport::new(&endpoint, credential)
    }

    pub(crate) async fn analyze(
        self,
        transport: &Transport,
        input: &Request,
        media_type: &str,
        content: &[u8],
    ) -> Result<Analysis, ExchangeError> {
        let body = self.request(input, media_type, content)?;
        let payload = transport
            .json(&["chat", "completions"], &[], Some(body))
            .await?;
        if !payload["error"].is_null() {
            return Err(ExchangeError::InvalidOutput);
        }
        let text = payload["choices"][0]["message"]["content"]
            .as_str()
            .filter(|text| !text.trim().is_empty())
            .ok_or(ExchangeError::InvalidOutput)?
            .to_owned();
        Ok(Analysis {
            text,
            cost: if matches!(self, Self::OpenRouter) {
                cost(&payload["usage"]["cost"])
            } else {
                None
            },
        })
    }

    fn request(
        self,
        input: &Request,
        media_type: &str,
        content: &[u8],
    ) -> Result<Value, ExchangeError> {
        if !input.valid() || content.is_empty() {
            return Err(ExchangeError::InvalidRequest);
        }
        let media = match input.operation {
            Operation::ImageRead if media_type.starts_with("image/") => {
                json!({"type":"image_url","image_url":{"url":format!("data:{media_type};base64,{}",STANDARD.encode(content))}})
            }
            Operation::AudioRead => {
                let format = match media_type {
                    "audio/mpeg" => "mp3",
                    "audio/x-wav" => "wav",
                    _ => media_type
                        .strip_prefix("audio/")
                        .filter(|format| !format.is_empty())
                        .ok_or(ExchangeError::InvalidRequest)?,
                };
                json!({"type":"input_audio","input_audio":{"data":STANDARD.encode(content),"format":format}})
            }
            Operation::VideoRead if media_type.starts_with("video/") => {
                json!({"type":"video_url","video_url":{"url":format!("data:{media_type};base64,{}",STANDARD.encode(content))}})
            }
            _ => return Err(ExchangeError::InvalidRequest),
        };
        Ok(
            json!({"model":input.model,"stream":false,"messages":[{"role":"user","content":[
                {"type":"text","text":input.prompt},media,
            ]}]}),
        )
    }
}

pub(crate) struct Analysis {
    pub text: String,
    pub cost: Option<f64>,
}

#[cfg(test)]
#[path = "tests/analysis_transport/mod.rs"]
mod tests;
