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
    model: crate::app::llm::model_admission::specialist::Model,
    input: DescriptionInput,
    instruction: String,
) -> Result<(String, Option<f64>), crate::app::harness::contracts::InferenceError> {
    use crate::app::harness::contracts::InferenceError;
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
    let driver = Driver::for_provider(&model.binding.provider_code).ok_or_else(unavailable)?;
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
mod tests {
    use super::*;
    use axum::{Json, Router, http::HeaderMap, routing::post};
    #[tokio::test]
    async fn media_analysis_sends_bytes_not_resource_addresses_and_preserves_provider_cost() {
        let app=Router::new().route("/v1/chat/completions",post(|headers:HeaderMap,Json(body):Json<Value>|async move{
            assert_eq!(headers["authorization"],"Bearer synthetic-api");
            assert_eq!(body["model"],"synthetic-test-model");
            let parts=body["messages"][0]["content"].as_array().unwrap();
            assert_eq!(parts[0],json!({"type":"text","text":"Describe this fixture"}));
            match parts[1]["type"].as_str() {
                Some("input_audio")=>assert_eq!(parts[1]["input_audio"],json!({"data":"AQID","format":"wav"})),
                Some("image_url")=>assert_eq!(parts[1]["image_url"]["url"],"data:image/png;base64,AQID"),
                Some("video_url")=>assert_eq!(parts[1]["video_url"]["url"],"data:video/mp4;base64,AQID"),
                _=>panic!("unrecognized content part"),
            }
            Json(json!({"choices":[{"message":{"content":"Synthetic finding"}}],"usage":{"cost":0.001}}))
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let provider = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let input = |op| {
            serde_json::from_value::<Request>(json!({"operation":op,"model":"synthetic-test-model",
            "prompt":"Describe this fixture"}))
            .unwrap()
        };
        let other = Driver::for_provider("mammouth").unwrap();
        let audio = other.transport(&base, "synthetic-api".into()).unwrap();
        assert_eq!(
            other
                .analyze(&audio, &input("audio_read"), "text/plain", &[1, 2, 3])
                .await
                .err(),
            Some(ExchangeError::InvalidRequest)
        );
        let result = other
            .analyze(&audio, &input("audio_read"), "audio/wav", &[1, 2, 3])
            .await
            .unwrap();
        assert_eq!(result.text, "Synthetic finding");
        assert_eq!(result.cost, None);
        let router = Driver::for_provider("openrouter").unwrap();
        let video = router
            .transport(&format!("{base}/v1"), "synthetic-api".into())
            .unwrap();
        assert_eq!(
            router
                .analyze(&video, &input("video_read"), "video/mp4", &[1, 2, 3])
                .await
                .unwrap()
                .cost,
            Some(0.001)
        );
        let image = router
            .analyze(&video, &input("image_read"), "image/png", &[1, 2, 3])
            .await
            .unwrap();
        assert_eq!(image.text, "Synthetic finding");
        assert_eq!(image.cost, Some(0.001));
        provider.abort();
    }

    #[tokio::test]
    async fn compatible_vision_sends_full_instructions_and_omits_absent_key() {
        let app = Router::new().route(
            "/v1/chat/completions",
            post(|headers: HeaderMap, Json(body): Json<Value>| async move {
                assert!(!headers.contains_key("authorization"));
                let parts = &body["messages"][0]["content"];
                assert_eq!(parts[0]["text"], "x".repeat(10_001));
                assert_eq!(parts[1]["image_url"]["url"], "data:image/gif;base64,AQID");
                Json(json!({"choices":[{"message":{"content":"Synthetic finding"}}]}))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/v1", listener.local_addr().unwrap());
        let provider = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let input = serde_json::from_value::<Request>(json!({"operation":"image_read",
            "model":"synthetic","prompt":"x".repeat(10_001)}))
        .unwrap();
        let driver = Driver::for_provider("openai_compatible").unwrap();
        let client = driver.transport(&base, String::new()).unwrap();
        let result = driver
            .analyze(&client, &input, "image/gif", &[1, 2, 3])
            .await
            .unwrap();
        assert_eq!(result.text, "Synthetic finding");
        provider.abort();
    }
}
