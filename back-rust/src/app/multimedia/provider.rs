//! Paid provider requests are never automatically repeated.
use std::time::Duration;

use serde_json::Value;
use url::Url;

use super::contracts::{self, ArtifactSource, ExchangeError};
use crate::{app::llm::provider_resources, bridge};

pub(crate) struct Transport {
    client: reqwest::Client,
    base: Url,
    credential: String,
}

impl Transport {
    pub(crate) fn new(base: &str, credential: String) -> Result<Self, ExchangeError> {
        if credential.trim().is_empty() {
            return Err(ExchangeError::InvalidRequest);
        }
        let base =
            provider_resources::safe_endpoint(base).map_err(|_| ExchangeError::InvalidRequest)?;
        let client = provider_resources::client().map_err(|_| ExchangeError::Unavailable)?;
        Ok(Self {
            client,
            base,
            credential,
        })
    }

    pub(crate) async fn json(
        &self,
        path: &[&str],
        query: &[(&str, &str)],
        body: Option<Value>,
    ) -> Result<Value, ExchangeError> {
        let post = body.is_some();
        let reply = self
            .request(path, query, body, false, "application/json")
            .await?;
        provider_resources::read_json(reply).await.map_err(|_| {
            if post {
                ExchangeError::UncertainSubmission
            } else {
                ExchangeError::Unavailable
            }
        })
    }

    pub(crate) async fn binary(
        &self,
        path: &[&str],
        query: &[(&str, &str)],
        body: Option<Value>,
        xi: bool,
        accept: &str,
        limit: usize,
    ) -> Result<Vec<u8>, ExchangeError> {
        let post = body.is_some();
        let response = self.request(path, query, body, xi, accept).await?;
        bounded(response, limit)
            .await
            .map_err(|error| match (post, error) {
                (true, ExchangeError::Unavailable) => ExchangeError::UncertainSubmission,
                _ => error,
            })
    }

    async fn request(
        &self,
        path: &[&str],
        query: &[(&str, &str)],
        body: Option<Value>,
        xi: bool,
        accept: &str,
    ) -> Result<reqwest::Response, ExchangeError> {
        let mut endpoint = self.base.clone();
        if path
            .iter()
            .any(|segment| *segment == "." || *segment == ".." || segment.is_empty())
        {
            return Err(ExchangeError::InvalidRequest);
        }
        endpoint
            .path_segments_mut()
            .map_err(|_| ExchangeError::InvalidRequest)?
            .pop_if_empty()
            .extend(path.iter().copied());
        if !query.is_empty() {
            endpoint
                .query_pairs_mut()
                .extend_pairs(query.iter().copied());
        }
        let post = body.is_some();
        let request = if let Some(body) = body {
            self.client.post(endpoint).json(&body)
        } else {
            self.client.get(endpoint)
        };
        let request = if xi {
            request.header("xi-api-key", &self.credential)
        } else {
            request.bearer_auth(&self.credential)
        };
        let response = request
            .header("Accept", accept)
            .timeout(Duration::from_secs(if post { 600 } else { 30 }))
            .send()
            .await
            .map_err(|_| {
                if post {
                    ExchangeError::UncertainSubmission
                } else {
                    ExchangeError::Unavailable
                }
            })?;
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        if status.is_client_error() && !matches!(status.as_u16(), 408 | 409 | 425 | 429) {
            return Err(ExchangeError::Rejected);
        }
        Err(if post {
            ExchangeError::UncertainSubmission
        } else {
            ExchangeError::Unavailable
        })
    }
}

pub(crate) async fn bounded(
    mut response: reqwest::Response,
    limit: usize,
) -> Result<Vec<u8>, ExchangeError> {
    if response.content_length().is_some_and(|n| n > limit as u64) {
        return Err(ExchangeError::InvalidOutput);
    }
    let mut buffer = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| ExchangeError::Unavailable)?
    {
        if chunk.len() > limit - buffer.len() {
            return Err(ExchangeError::InvalidOutput);
        }
        buffer.extend_from_slice(&chunk);
    }
    Ok(buffer)
}

pub(crate) fn identifier(raw: &Value) -> Option<&str> {
    raw.as_str().filter(|id| {
        !id.is_empty()
            && id.chars().count() <= 255
            && !id.chars().any(char::is_control)
            && !matches!(*id, "." | "..")
    })
}

pub(crate) fn cost(value: &Value) -> Option<f64> {
    value.as_f64().filter(|n| n.is_finite() && *n >= 0.0)
}

pub(crate) fn public_artifact(value: &Value) -> Result<ArtifactSource, ExchangeError> {
    let url = Url::parse(value.as_str().ok_or(ExchangeError::InvalidOutput)?)
        .map_err(|_| ExchangeError::InvalidOutput)?;
    super::download::validate(&url)?;
    Ok(ArtifactSource::PublicUrl(url))
}

#[derive(Clone, Copy)]
pub(crate) enum Provider {
    OpenRouter,
    BytePlus,
    SunoApi,
    ElevenLabs,
}

impl Provider {
    pub(crate) fn from_code(code: &str) -> Option<Self> {
        match code {
            "openrouter" => Some(Self::OpenRouter),
            "byteplus" => Some(Self::BytePlus),
            "sunoapi" => Some(Self::SunoApi),
            "elevenlabs" => Some(Self::ElevenLabs),
            _ => None,
        }
    }

    pub(crate) async fn submit(
        self,
        transport: &Transport,
        input: &contracts::Request,
        callback: &str,
        frames: &[contracts::Frame],
    ) -> Result<contracts::Observation, ExchangeError> {
        if !input.valid() {
            return Err(ExchangeError::InvalidRequest);
        }
        if !frames.is_empty() && !matches!(self, Self::BytePlus) {
            return Err(ExchangeError::InvalidRequest);
        }
        match self {
            Self::OpenRouter => bridge::openrouter::generation::submit(transport, input).await,
            Self::BytePlus => bridge::byteplus::generation::submit(transport, input, frames).await,
            Self::SunoApi => bridge::sunoapi::generation::submit(transport, input, callback).await,
            Self::ElevenLabs => bridge::elevenlabs::generation::submit(transport, input).await,
        }
    }

    pub(crate) async fn poll(
        self,
        transport: &Transport,
        input: &contracts::Request,
        external_id: &str,
    ) -> Result<contracts::Observation, ExchangeError> {
        if !input.valid() || identifier(&Value::String(external_id.to_owned())).is_none() {
            return Err(ExchangeError::InvalidRequest);
        }
        match self {
            Self::OpenRouter => {
                bridge::openrouter::generation::poll(transport, input, external_id).await
            }
            Self::BytePlus => bridge::byteplus::generation::poll(transport, external_id).await,
            Self::SunoApi => bridge::sunoapi::generation::poll(transport, external_id).await,
            Self::ElevenLabs => Err(ExchangeError::InvalidRequest),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        Json, Router,
        extract::{Path, Query},
        http::HeaderMap,
        routing::{get, post},
    };
    use contracts::{Observation, Request};
    use serde_json::json;

    #[tokio::test]
    async fn asynchronous_providers_reuse_authenticated_task_ids_and_never_resubmit_on_poll() {
        let routes = Router::new()
            .route("/byte/contents/generations/tasks", post(|headers: HeaderMap, Json(body): Json<Value>| async move {
                assert_eq!(headers["authorization"],"Bearer synthetic");
                assert_eq!(body["content"][0]["text"],"Synthetic footage");
                Json(json!({"id":"byte/task"}))
            }))
            .route("/byte/contents/generations/tasks/{id}", get(|Path(id): Path<String>, headers: HeaderMap| async move {
                assert_eq!(headers["authorization"],"Bearer synthetic");
                assert_eq!(id,"byte/task");
                Json(json!({"status":"succeeded","content":{"video_url":"https://media.example.invalid/video.mp4?signature=synthetic"}}))
            }))
            .route("/suno/generate", post(|headers: HeaderMap, Json(body): Json<Value>| async move {
                assert_eq!(headers["authorization"],"Bearer synthetic");
                assert_eq!(body["callBackUrl"],"https://public.example.invalid/callback/token");
                Json(json!({"code":200,"data":{"taskId":"suno task"}}))
            }))
            .route("/suno/generate/record-info", get(|Query(query): Query<std::collections::HashMap<String,String>>, headers: HeaderMap| async move {
                assert_eq!(headers["authorization"],"Bearer synthetic");
                assert_eq!(query["taskId"],"suno task");
                Json(json!({"code":200,"data":{"status":"SUCCESS","response":{"sunoData":[
                    {"id":"track-id","audioUrl":"https://media.example.invalid/track.mp3"}
                ]}}}))
            }))
            .route("/router/videos/models", get(||async{
                Json(json!({"data":[{"id":"test/video","supported_durations":[5]}]}))
            }))
            .route("/router/videos", post(|headers: HeaderMap, Json(body): Json<Value>| async move{
                assert_eq!(headers["authorization"],"Bearer synthetic");
                assert_eq!(body["duration"],5);
                Json(json!({"id":"router-task"}))
            }))
            .route("/router/videos/router-task", get(||async{
                Json(json!({"status":"completed","usage":{"cost":0.012},
                    "unsigned_urls":["https://untrusted.example.invalid/ignored"]}))
            }))
            .route("/router/videos/router-task/content", get(|headers: HeaderMap|async move{
                assert_eq!(headers["authorization"],"Bearer synthetic");
                ([("content-type","video/mp4")],b"\x00\x00\x00\x18ftypisom".as_slice())
            }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let provider = tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
        let callback = "https://public.example.invalid/callback/token";
        for (code, prefix, input, id, output) in [
            (
                "byteplus",
                "byte",
                json!({"operation":"video_generate","model":"dreamina-seedance-2-0-fast-260128",
                "prompt":"Synthetic footage","duration":5}),
                "byte/task",
                "0",
            ),
            (
                "sunoapi",
                "suno",
                json!({"operation":"music_generate","model":"V5",
                "prompt":"Synthetic music"}),
                "suno task",
                "track-id",
            ),
            (
                "openrouter",
                "router",
                json!({"operation":"video_generate","model":"test/video",
                "prompt":"Synthetic video","duration":5}),
                "router-task",
                "0",
            ),
        ] {
            let input: Request = serde_json::from_value(input).unwrap();
            let vendor = Provider::from_code(code).unwrap();
            let transport =
                Transport::new(&format!("{base}/{prefix}"), "synthetic".into()).unwrap();
            let result = vendor
                .submit(&transport, &input, callback, &[])
                .await
                .unwrap();
            let Observation::Running { external_id } = result else {
                panic!("expected a task id")
            };
            assert_eq!(external_id, id);
            let Observation::Complete {
                external_id,
                artifacts,
                cost,
            } = vendor.poll(&transport, &input, &external_id).await.unwrap()
            else {
                panic!("expected a completed task")
            };
            assert_eq!(external_id.as_deref(), Some(id));
            assert_eq!(artifacts[0].external_id, output);
            if code == "openrouter" {
                assert!(matches!(artifacts[0].source, ArtifactSource::Content(_)));
                assert_eq!(cost, Some(0.012));
            }
        }
        provider.abort();
    }
}
