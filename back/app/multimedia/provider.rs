//! Paid provider requests are never automatically repeated.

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
    ) -> Result<Vec<u8>, ExchangeError> {
        let post = body.is_some();
        let response = self.request(path, query, body, xi, accept).await?;
        read_body(response)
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
        let request = if self.credential.trim().is_empty() {
            request
        } else if xi {
            request.header("xi-api-key", &self.credential)
        } else {
            request.bearer_auth(&self.credential)
        };
        let response = request
            .header("Accept", accept)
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

pub(crate) async fn read_body(mut response: reqwest::Response) -> Result<Vec<u8>, ExchangeError> {
    let mut buffer = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| ExchangeError::Unavailable)?
    {
        buffer
            .try_reserve(chunk.len())
            .map_err(|_| ExchangeError::Unavailable)?;
        buffer.extend_from_slice(&chunk);
    }
    Ok(buffer)
}

pub(crate) fn identifier(raw: &Value) -> Option<&str> {
    // The provider task id is a URL query value and lives in JSONB. It is
    // distinct from the varchar(255) track id of an output receipt.
    raw.as_str()
        .filter(|id| !id.is_empty() && !id.contains('\0'))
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

// Model restrictions imposed by each media adapter in addition to the
// operation/provider pair already checked by specialist::select_in.
pub(crate) fn supported_model(operation: &str, provider: &str, model: &str) -> bool {
    match (operation, provider) {
        ("audio_listen" | "video_read", code) => {
            super::analysis_transport::Driver::for_provider(code).is_some()
        }
        ("music_generate", "openrouter") => !model.is_empty(),
        ("music_generate", "elevenlabs") => model.starts_with("music_"),
        ("music_generate", "sunoapi") => bridge::sunoapi::generation::model_supported(model),
        ("sound_generate", "sunoapi") => model
            .strip_prefix("sound:")
            .is_some_and(bridge::sunoapi::generation::model_supported),
        ("sound_generate", "elevenlabs") => model.starts_with("eleven_text_to_sound"),
        _ => false,
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Provider {
    OpenRouter,
    SunoApi,
    ElevenLabs,
}

impl Provider {
    pub(crate) fn from_code(code: &str) -> Option<Self> {
        match code {
            "openrouter" => Some(Self::OpenRouter),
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
    ) -> Result<contracts::Observation, ExchangeError> {
        if !input.valid() {
            return Err(ExchangeError::InvalidRequest);
        }
        match self {
            Self::OpenRouter => bridge::openrouter::generation::submit(transport, input).await,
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
            Self::SunoApi => bridge::sunoapi::generation::poll(transport, external_id).await,
            Self::OpenRouter | Self::ElevenLabs => Err(ExchangeError::InvalidRequest),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        Json, Router,
        extract::Query,
        http::HeaderMap,
        routing::{get, post},
    };
    use contracts::{Observation, Request};
    use serde_json::json;

    #[tokio::test]
    async fn sunoapi_distinguishes_rejected_admission_from_transient_polling_errors() {
        let callback = "https://example.invalid/callback";
        let routes = Router::new()
            .route("/generate/sounds", post(move |headers:HeaderMap, Json(body):Json<Value>| async move {
                assert_eq!(headers["authorization"],"Bearer synthetic");
                assert_eq!(body,json!({"model":"V5","callBackUrl":callback,"prompt":"Rain","soundLoop":true}));
                Json(json!({"code":429}))
            }))
            .route("/generate", post(move |Json(body):Json<Value>| async move {
                assert_eq!(body,json!({"model":"V5_5","callBackUrl":callback,"prompt":"Words","title":"Rain","style":"Jazz","duration":360,"instrumental":false,"customMode":true}));
                Json(json!({"code":200,"data":{"taskId":"song/1"}}))
            }))
            .route("/generate/record-info",get(|Query(query):Query<std::collections::HashMap<String,String>>| async move {
                Json(match query["taskId"].as_str(){
                    "song/1"=>json!({"code":429}),
                    "callback"=>json!({"code":200,"data":{"status":"CALLBACK_EXCEPTION"}}),
                    "failed"=>json!({"code":200,"data":{"status":"GENERATE_AUDIO_FAILED"}}),
                    "tracks"=>json!({"code":200,"data":{"status":"SUCCESS","response":{"sunoData":[
                        {"id":"first","audioUrl":"https://example.invalid/first.mp3"},
                        {"audio_url":"https://example.invalid/second.mp3"}
                    ]}}}),
                    _=>panic!("unexpected poll"),
                })
            }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let transport = Transport::new(
            &format!("http://{}", listener.local_addr().unwrap()),
            "synthetic".into(),
        )
        .unwrap();
        let service = tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
        let provider = Provider::SunoApi;
        let sound: Request = serde_json::from_value(
            json!({"operation":"sound_generate","model":"sound:V5","prompt":"Rain","loop":true}),
        )
        .unwrap();
        assert!(matches!(
            provider
                .submit(&transport, &sound, "http://example.invalid")
                .await,
            Err(ExchangeError::InvalidRequest)
        ));
        assert!(matches!(
            provider.submit(&transport, &sound, callback).await,
            Err(ExchangeError::Rejected)
        ));
        let mut song:Request=serde_json::from_value(json!({"operation":"music_generate","model":"V5_5","prompt":"Song","title":"Rain","style":"Jazz","lyrics":"Words","duration":361})).unwrap();
        assert!(matches!(
            provider.submit(&transport, &song, callback).await,
            Err(ExchangeError::InvalidRequest)
        ));
        song.duration = Some(360);
        let Ok(Observation::Running { external_id }) =
            provider.submit(&transport, &song, callback).await
        else {
            panic!("missing admission")
        };
        assert!(matches!(
            provider.poll(&transport, &song, &external_id).await,
            Err(ExchangeError::Unavailable)
        ));
        assert!(matches!(
            provider.poll(&transport, &song, "callback").await,
            Ok(Observation::Unknown)
        ));
        assert!(matches!(
            provider.poll(&transport, &song, "failed").await,
            Ok(Observation::Failed)
        ));
        let Ok(Observation::Complete { artifacts, .. }) =
            provider.poll(&transport, &song, "tracks").await
        else {
            panic!("missing tracks")
        };
        assert_eq!(artifacts.len(), 2);
        assert_eq!(artifacts[0].external_id, "first");
        assert_eq!(artifacts[1].external_id, "1");
        assert!(supported_model("sound_generate", "sunoapi", "sound:V6"));
        assert!(supported_model("music_generate", "sunoapi", "V6_1_WILD"));
        assert!(supported_model(
            "audio_listen",
            "openai_compatible",
            "synthetic"
        ));
        assert_eq!(identifier(&json!(".".repeat(300))).unwrap().len(), 300);
        service.abort();
    }

    #[tokio::test]
    async fn sunoapi_reuses_the_authenticated_task_id_without_resubmitting() {
        let routes = Router::new()
            .route("/generate", post(|headers: HeaderMap, Json(body): Json<Value>| async move {
                assert_eq!(headers["authorization"],"Bearer synthetic");
                assert_eq!(body["callBackUrl"],"https://public.example.invalid/callback/token");
                Json(json!({"code":200,"data":{"taskId":"suno task"}}))
            }))
            .route("/generate/record-info", get(|Query(query): Query<std::collections::HashMap<String,String>>, headers: HeaderMap| async move {
                assert_eq!(headers["authorization"],"Bearer synthetic");
                assert_eq!(query["taskId"],"suno task");
                Json(json!({"code":200,"data":{"status":"SUCCESS","response":{"sunoData":[
                    {"id":"track-id","audioUrl":"https://media.example.invalid/track.mp3"}
                ]}}}))
            }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let provider = tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
        let callback = "https://public.example.invalid/callback/token";
        let input: Request = serde_json::from_value(json!({
            "operation":"music_generate","model":"V5","prompt":"Synthetic music"
        })).unwrap();
        let vendor = Provider::from_code("sunoapi").unwrap();
        let transport = Transport::new(&base, "synthetic".into()).unwrap();
        let result = vendor.submit(&transport, &input, callback).await.unwrap();
        let Observation::Running { external_id } = result else {
            panic!("expected a task id")
        };
        assert_eq!(external_id, "suno task");
        let Observation::Complete { external_id, artifacts, .. } =
            vendor.poll(&transport, &input, &external_id).await.unwrap()
        else {
            panic!("expected a completed task")
        };
        assert_eq!(external_id.as_deref(), Some("suno task"));
        assert_eq!(artifacts[0].external_id, "track-id");
        provider.abort();
    }
}
