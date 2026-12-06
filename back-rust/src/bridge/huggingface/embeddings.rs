//! Live Hugging Face model routing for the two supported embedding protocols.

use std::io;

use rig_core::http_client::{
    self as http, Bytes, Error, HttpClientExt, LazyBody, MultipartForm, Request, Response,
    StreamingResponse,
};
use rig_reqwest::ReqwestClient;
use serde::Deserialize;
use url::Url;

const HUB: &str = "https://huggingface.co/api/models/";
const ROUTER: &str = "https://router.huggingface.co/";
const HUB_RESPONSE_LIMIT: usize = 4_000_000;
const EMBEDDING_RESPONSE_LIMIT: usize = 32_000_000;

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
pub(crate) enum EmbeddingProtocol {
    #[serde(rename = "hf-inference")]
    Native,
    #[serde(rename = "deepinfra")]
    DeepInfra,
    #[serde(other)]
    Unsupported,
}

pub(crate) struct HuggingFaceEmbeddings {
    hub: Url,
    router: Url,
    model: String,
    authorization: Option<http::HeaderValue>,
    client: reqwest::Client,
}

pub(crate) struct EmbeddingRoute {
    pub endpoint: Url,
    pub model: String,
    pub protocol: EmbeddingProtocol,
    pub authorization: http::HeaderValue,
    pub transport: BoundedEmbeddingTransport,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum EmbeddingError {
    Credentials,
    Model,
    Dimensions,
    Discovery,
}

impl HuggingFaceEmbeddings {
    pub fn new(
        model: String,
        token: &str,
        transport: ReqwestClient,
    ) -> Result<Self, EmbeddingError> {
        Self::with_endpoints(
            model,
            token,
            transport,
            Url::parse(HUB).expect("fixed Hub URL"),
            Url::parse(ROUTER).expect("fixed Hugging Face router URL"),
        )
    }

    pub fn model(&self) -> &str {
        &self.model
    }

    fn with_endpoints(
        model: String,
        token: &str,
        transport: ReqwestClient,
        hub: Url,
        router: Url,
    ) -> Result<Self, EmbeddingError> {
        let authorization = (!token.is_empty())
            .then(|| http::HeaderValue::from_str(&format!("Bearer {token}")).ok())
            .flatten()
            .map(|mut header| {
                header.set_sensitive(true);
                header
            });
        let client = transport
            .inner()
            .cloned()
            .ok_or(EmbeddingError::Discovery)?;
        Ok(Self {
            hub,
            router,
            model,
            authorization,
            client,
        })
    }

    #[cfg(test)]
    pub(crate) fn fixture(
        model: String,
        token: &str,
        transport: ReqwestClient,
        origin: &Url,
    ) -> Self {
        Self::with_endpoints(
            model,
            token,
            transport,
            origin.join("api/models/").unwrap(),
            origin.clone(),
        )
        .unwrap()
    }

    pub async fn resolve(
        self,
        dimensions: Option<usize>,
    ) -> Result<EmbeddingRoute, EmbeddingError> {
        let (org, model, selected) = split_model(&self.model)?;
        let authorization = self.authorization.ok_or(EmbeddingError::Credentials)?;
        let mut endpoint = self.hub;
        endpoint
            .path_segments_mut()
            .map_err(|_| EmbeddingError::Discovery)?
            .pop_if_empty()
            .extend([org, model]);
        endpoint
            .query_pairs_mut()
            .append_pair("expand", "inferenceProviderMapping")
            .append_pair("expand", "tags");
        let response = self
            .client
            .get(endpoint)
            .header("authorization", authorization.clone())
            .header("accept-encoding", "identity")
            .send()
            .await
            .map_err(|_| EmbeddingError::Discovery)?;
        let payload = read_bounded(response, HUB_RESPONSE_LIMIT)
            .await
            .map_err(|_| EmbeddingError::Discovery)?;
        let catalog: Catalog =
            serde_json::from_slice(payload.body()).map_err(|_| EmbeddingError::Discovery)?;
        let (protocol, provider_id) = catalog.route(selected).ok_or(EmbeddingError::Discovery)?;
        let mut endpoint = self.router;
        let effective = match protocol {
            EmbeddingProtocol::Native => {
                if dimensions.is_some() {
                    return Err(EmbeddingError::Dimensions);
                }
                endpoint
                    .path_segments_mut()
                    .map_err(|_| EmbeddingError::Discovery)?
                    .pop_if_empty()
                    .extend([
                        "hf-inference",
                        "models",
                        org,
                        model,
                        "pipeline",
                        "feature-extraction",
                    ]);
                self.model
            }
            EmbeddingProtocol::DeepInfra => {
                endpoint.set_path("/deepinfra/v1/openai/embeddings");
                provider_id.to_owned()
            }
            EmbeddingProtocol::Unsupported => return Err(EmbeddingError::Discovery),
        };
        Ok(EmbeddingRoute {
            endpoint,
            model: effective,
            protocol,
            authorization,
            transport: BoundedEmbeddingTransport(self.client),
        })
    }
}

fn split_model(model: &str) -> Result<(&str, &str, Option<EmbeddingProtocol>), EmbeddingError> {
    let (name, selected) = match model.split_once(':') {
        Some((name, "hf-inference")) => (name, Some(EmbeddingProtocol::Native)),
        Some((name, "deepinfra")) => (name, Some(EmbeddingProtocol::DeepInfra)),
        Some(_) => return Err(EmbeddingError::Model),
        None => (model, None),
    };
    let (org, model) = name.split_once('/').ok_or(EmbeddingError::Model)?;
    if [org, model].iter().any(|segment| {
        matches!(*segment, "" | "." | "..")
            || !segment
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_'))
    }) {
        return Err(EmbeddingError::Model);
    }
    Ok((org, model, selected))
}

#[derive(Deserialize)]
struct Catalog {
    #[serde(rename = "inferenceProviderMapping")]
    mappings: Mappings,
    #[serde(default)]
    tags: Vec<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Mappings {
    ByProvider(ProviderMappings),
    Listed(Vec<ListedMapping>),
}

#[derive(Deserialize)]
struct ProviderMappings {
    #[serde(rename = "hf-inference")]
    native: Option<Mapping>,
    deepinfra: Option<Mapping>,
}

#[derive(Deserialize)]
struct ListedMapping {
    provider: EmbeddingProtocol,
    #[serde(flatten)]
    mapping: Mapping,
}

#[derive(Deserialize)]
struct Mapping {
    task: Option<String>,
    status: Option<String>,
    #[serde(rename = "providerId")]
    provider_id: Option<String>,
}

impl Catalog {
    fn route(&self, selected: Option<EmbeddingProtocol>) -> Option<(EmbeddingProtocol, &str)> {
        [EmbeddingProtocol::Native, EmbeddingProtocol::DeepInfra]
            .into_iter()
            .filter(|protocol| selected.is_none_or(|selected| selected == *protocol))
            .find_map(|protocol| self.live_model(protocol).map(|id| (protocol, id)))
    }

    fn live_model(&self, protocol: EmbeddingProtocol) -> Option<&str> {
        let eligible = |mapping: &Mapping| {
            mapping.status.as_deref() == Some("live")
                && match mapping.task.as_deref() {
                    Some("feature-extraction") => true,
                    Some("sentence-similarity") => {
                        protocol == EmbeddingProtocol::Native
                            && self.tags.iter().any(|tag| tag == "feature-extraction")
                    }
                    _ => false,
                }
                && mapping
                    .provider_id
                    .as_ref()
                    .is_some_and(|id| !id.is_empty())
        };
        let mapping = match &self.mappings {
            Mappings::Listed(mappings) => mappings
                .iter()
                .find(|listed| listed.provider == protocol && eligible(&listed.mapping))
                .map(|listed| &listed.mapping),
            Mappings::ByProvider(mappings) => match protocol {
                EmbeddingProtocol::Native => mappings.native.as_ref(),
                EmbeddingProtocol::DeepInfra => mappings.deepinfra.as_ref(),
                EmbeddingProtocol::Unsupported => None,
            }
            .filter(|mapping| eligible(mapping)),
        }?;
        mapping.provider_id.as_deref()
    }
}

/// A separate buffered Rig transport for HF's capped embedding response.
/// Reuse Galaris's configured reqwest client, including its redirect policy.
#[derive(Clone)]
pub(crate) struct BoundedEmbeddingTransport(reqwest::Client);

impl HttpClientExt for BoundedEmbeddingTransport {
    fn send<T, U>(
        &self,
        request: Request<T>,
    ) -> impl Future<Output = http::Result<Response<LazyBody<U>>>> + Send + 'static
    where
        T: Into<Bytes> + Send,
        U: From<Bytes> + Send + 'static,
    {
        let (parts, body) = request.into_parts();
        let request = self
            .0
            .request(parts.method, parts.uri.to_string())
            .headers(parts.headers)
            .header("accept-encoding", "identity")
            .body(body.into());
        async move {
            let response = request.send().await.map_err(Error::instance)?;
            let response = read_bounded(response, EMBEDDING_RESPONSE_LIMIT).await?;
            Ok(response.map(|data| Box::pin(async move { Ok(U::from(data)) }) as LazyBody<U>))
        }
    }

    fn send_multipart<U>(
        &self,
        _: Request<MultipartForm>,
    ) -> impl Future<Output = http::Result<Response<LazyBody<U>>>> + Send + 'static
    where
        U: From<Bytes> + Send + 'static,
    {
        std::future::ready(Err(unsupported()))
    }

    async fn send_streaming<T>(&self, _: Request<T>) -> http::Result<StreamingResponse>
    where
        T: Into<Bytes> + Send,
    {
        Err(unsupported())
    }
}

fn unsupported() -> Error {
    Error::instance(io::Error::other(
        "Hugging Face embeddings use a buffered JSON response.",
    ))
}

async fn read_bounded(
    mut response: reqwest::Response,
    limit: usize,
) -> http::Result<Response<Bytes>> {
    let status = response.status();
    if !status.is_success() {
        return Err(Error::non_success_with_details(
            status,
            response.headers().clone(),
            String::new(),
        ));
    }
    let too_large = || {
        Error::instance(io::Error::other(
            "Hugging Face response exceeds its size limit.",
        ))
    };
    if response
        .content_length()
        .is_some_and(|size| size > limit as u64)
    {
        return Err(too_large());
    }
    let headers = response.headers().clone();
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(Error::instance)? {
        if chunk.len() > limit - body.len() {
            return Err(too_large());
        }
        body.extend_from_slice(&chunk);
    }
    let mut result = Response::new(Bytes::from(body));
    *result.status_mut() = status;
    *result.headers_mut() = headers;
    Ok(result)
}
