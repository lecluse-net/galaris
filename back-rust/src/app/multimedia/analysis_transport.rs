//! Binary input parts for specialist analysis, independent of file permissions.
//! Only File Share's already materialized, probed contents may cross this boundary.
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};

use super::{
    contracts::{ExchangeError, Operation, Request},
    provider::{Transport, cost},
};

const MAX_INPUT_BYTES: usize = 32_000_000;

#[derive(Clone, Copy)]
pub(crate) enum Driver {
    OpenRouter,
    Mammouth,
}

impl Driver {
    pub(crate) fn for_provider(code: &str) -> Option<Self> {
        match code {
            "openrouter" => Some(Self::OpenRouter),
            "mammouth" => Some(Self::Mammouth),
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
        if !input.valid() || content.is_empty() || content.len() > MAX_INPUT_BYTES {
            return Err(ExchangeError::InvalidRequest);
        }
        let media = match input.operation {
            Operation::ImageRead
                if matches!(media_type, "image/png" | "image/jpeg" | "image/webp") =>
            {
                json!({"type":"image_url","image_url":{"url":format!("data:{media_type};base64,{}",STANDARD.encode(content))}})
            }
            Operation::AudioRead => {
                let format = match (self, media_type) {
                    (_, "audio/mpeg") => "mp3",
                    (_, "audio/wav" | "audio/x-wav") => "wav",
                    (Self::OpenRouter, "audio/flac") => "flac",
                    (Self::OpenRouter, "audio/ogg") => "ogg",
                    (Self::OpenRouter, "audio/mp4") => "mp4",
                    (Self::OpenRouter, "audio/webm") => "webm",
                    _ => return Err(ExchangeError::InvalidRequest),
                };
                json!({"type":"input_audio","input_audio":{"data":STANDARD.encode(content),"format":format}})
            }
            Operation::VideoRead
                if matches!(
                    media_type,
                    "video/mp4"
                        | "video/webm"
                        | "video/quicktime"
                        | "video/mpeg"
                        | "video/ogg"
                        | "video/x-matroska"
                        | "video/x-msvideo"
                        | "video/x-ms-wmv"
                        | "video/3gpp"
                ) =>
            {
                if matches!(self, Self::Mammouth)
                    && !matches!(media_type, "video/mp4" | "video/webm" | "video/quicktime")
                {
                    return Err(ExchangeError::InvalidRequest);
                }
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
                .analyze(&audio, &input("audio_read"), "audio/ogg", &[1, 2, 3])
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
}
