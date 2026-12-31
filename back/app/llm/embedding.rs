//! OpenAI-compatible embedding calls through Rig's buffered operation.

use axum::http::{Request, header};
use rig_core::{
    completion::Usage as RigUsage,
    driver::Model,
    embeddings::{Embedding, EmbeddingResponse},
    error::{EncodeError, ProviderError},
    operation::Embedding as Operation,
    wire::{
        Body, Capabilities, Decoder, Descriptor, Encoded, Flow, Framing, Mode, Out, Wire,
        WireEvent, WireFrame, document::Unreassembled,
    },
};
use rig_reqwest::ReqwestClient;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use url::Url;

use crate::{
    app::harness::contracts::{InferenceError, Usage, UsageQuality},
    bridge::huggingface::{EmbeddingError, EmbeddingProtocol as HfProtocol, HuggingFaceEmbeddings},
};

#[cfg(test)]
#[path = "tests/embedding/mod.rs"]
mod tests;

pub(super) struct EmbeddingBatch {
    texts: Vec<String>,
    dimensions: Option<usize>,
}

pub(super) const CONNECTION_FAILED: &str = "Could not connect to the embedding provider.";
pub(super) const TIMED_OUT: &str = "The embedding provider request timed out.";
pub(super) const READ_FAILED: &str = "Could not read the embedding provider response.";
pub(super) const TRANSPORT_FAILED: &str = "The embedding provider request failed during transport.";

impl EmbeddingBatch {
    pub fn new(mut texts: Vec<String>, dimensions: Option<usize>) -> Result<Self, InferenceError> {
        if texts.is_empty() || dimensions == Some(0)
        {
            return Err(InferenceError::InvalidRequest(
                "Invalid embedding batch size or dimensions.",
            ));
        }
        for text in &mut texts {
            if text.is_empty() {
                return Err(InferenceError::InvalidRequest(
                    "Embedding inputs must be non-empty.",
                ));
            }
            let trimmed = text.trim();
            if trimmed.len() != text.len() {
                *text = trimmed.to_owned();
            }
        }
        Ok(Self { texts, dimensions })
    }

    pub fn len(&self) -> usize {
        self.texts.len()
    }

    pub fn dimensions(&self) -> Option<usize> {
        self.dimensions
    }
}

pub(super) struct EmbeddingOutput {
    pub vectors: Vec<Vec<f64>>,
    pub receipt: EmbeddingReceipt,
    pub raw_usage: Option<Map<String, Value>>,
    pub usage: Usage,
}

pub(in crate::app::llm) struct EmbeddingReceipt {
    pub model: String,
    pub upstream_request_id: Option<String>,
    pub total_tokens: Option<i32>,
}

pub(super) struct EmbeddingDriver {
    backend: EmbeddingBackend,
    dimensions: Option<usize>,
}

enum EmbeddingBackend {
    OpenAi(EmbeddingsWire, ReqwestClient),
    HuggingFace(HuggingFaceEmbeddings),
}

#[derive(Clone, Copy)]
enum Protocol {
    OpenAi,
    HuggingFaceNative,
    HuggingFaceDeepInfra,
}

impl EmbeddingDriver {
    pub fn new(
        base_url: &str,
        model: String,
        api_key: String,
        ollama: bool,
        dimensions: Option<usize>,
    ) -> Result<Self, InferenceError> {
        let mut endpoint = Url::parse(base_url)
            .ok()
            .filter(|url| {
                matches!(url.scheme(), "http" | "https")
                    && url.has_host()
                    && url.username().is_empty()
                    && url.password().is_none()
                    && url.query().is_none()
                    && url.fragment().is_none()
            })
            .ok_or(InferenceError::Unavailable(
                "Invalid embedding provider URL.",
            ))?;
        let path = endpoint.path().trim_end_matches('/');
        let prefix = if ollama && !path.ends_with("/v1") {
            "/v1"
        } else {
            ""
        };
        endpoint.set_path(&format!("{path}{prefix}/embeddings"));
        let authorization = if api_key.is_empty() {
            None
        } else {
            let mut value = header::HeaderValue::from_str(&format!("Bearer {api_key}"))
                .map_err(|_| InferenceError::Unavailable("Invalid embedding credential."))?;
            value.set_sensitive(true);
            Some(value)
        };
        Ok(Self {
            backend: EmbeddingBackend::OpenAi(
                EmbeddingsWire {
                    endpoint,
                    model,
                    authorization,
                    dimensions,
                    protocol: Protocol::OpenAi,
                },
                super::rig::provider_transport()?,
            ),
            dimensions,
        })
    }

    pub fn huggingface(
        model: String,
        api_key: &str,
        dimensions: Option<usize>,
    ) -> Result<Self, InferenceError> {
        let configured =
            HuggingFaceEmbeddings::new(model, api_key, super::rig::provider_transport()?).map_err(
                |_| {
                    InferenceError::Unavailable("The Hugging Face inference client is unavailable.")
                },
            )?;
        Ok(Self {
            backend: EmbeddingBackend::HuggingFace(configured),
            dimensions,
        })
    }

    pub async fn run(self, batch: EmbeddingBatch) -> Result<EmbeddingOutput, InferenceError> {
        let mut diagnostic = Value::Null;
        self.run_traced(batch, &mut diagnostic).await
    }

    pub async fn run_traced(
        self,
        batch: EmbeddingBatch,
        diagnostic: &mut Value,
    ) -> Result<EmbeddingOutput, InferenceError> {
        diagnostic["input_bytes"] = json!(batch.texts.iter().map(String::len).sum::<usize>());
        if self.dimensions != batch.dimensions {
            return Err(InferenceError::InvalidRequest(
                "Embedding dimensions changed.",
            ));
        }
        if batch.texts.iter().any(String::is_empty) {
            return Err(InferenceError::Provider(
                "Embedding inputs must be non-empty.",
            ));
        }
        let (reply, requested_model) = match self.backend {
            EmbeddingBackend::OpenAi(wire, transport) => {
                let requested_model = wire.model.clone();
                (
                    Model::new(wire, transport).call(batch.texts).await,
                    requested_model,
                )
            }
            EmbeddingBackend::HuggingFace(configured) => {
                let requested_model = configured.model().to_owned();
                let route = configured
                    .resolve(batch.dimensions)
                    .await
                    .map_err(|error| {
                        InferenceError::Provider(match error {
                            EmbeddingError::Dimensions => {
                                "HF Inference embeddings do not support selecting dimensions."
                            }
                            EmbeddingError::Credentials => {
                                "A Hugging Face inference token is required."
                            }
                            _ => "No usable Hugging Face embedding route was discovered.",
                        })
                    })?;
                let protocol = match route.protocol {
                    HfProtocol::Native => Protocol::HuggingFaceNative,
                    HfProtocol::DeepInfra => Protocol::HuggingFaceDeepInfra,
                    HfProtocol::Unsupported => {
                        return Err(InferenceError::Provider(
                            "Unsupported Hugging Face embedding route.",
                        ));
                    }
                };
                let wire = EmbeddingsWire {
                    endpoint: route.endpoint,
                    model: route.model,
                    authorization: Some(route.authorization),
                    dimensions: batch.dimensions,
                    protocol,
                };
                (
                    Model::new(wire, route.transport).call(batch.texts).await,
                    requested_model,
                )
            }
        };
        let reply = reply.map_err(|error| {
            // Provider bodies, headers and transport errors may contain private input.
            diagnostic["http_status"] = json!(error.provider_response_status().map(|s| s.as_u16()));
            diagnostic["retryable"] = json!(error.is_retryable());
            let reason = match &error {
                ProviderError::MismatchedDimensions { requested, returned, .. } => {
                    diagnostic["expected_width"] = json!(requested);
                    diagnostic["received_width"] = json!(returned);
                    "dimension_mismatch"
                }
                ProviderError::Response(message) if message == "Invalid embedding indexes." => "invalid_indexes",
                ProviderError::Response(message) if message == "Invalid embedding vectors." => "invalid_vectors",
                ProviderError::InvalidAuthentication(_) => "authentication",
                ProviderError::Truncated => "truncated_response",
                ProviderError::Http(transport) => {
                    // Rig does not expose Http through ProviderError::source().
                    let mut cause = std::error::Error::source(transport.as_ref());
                    let mut reason = "transport";
                    while let Some(source) = cause {
                        if let Some(http) = source.downcast_ref::<reqwest::Error>() {
                            reason = if http.is_timeout() { "timeout" }
                                else if http.is_connect() { "connection" }
                                else if http.is_body() || http.is_decode() { "response_body" }
                                else { "transport" };
                            break;
                        }
                        cause = source.source();
                    }
                    reason
                }
                ProviderError::Json(_) => "invalid_json",
                _ => error.kind().code(),
            };
            diagnostic["reason"] = json!(reason);
            InferenceError::Provider(match reason {
                "connection" => CONNECTION_FAILED,
                "timeout" => TIMED_OUT,
                "response_body" => READ_FAILED,
                "transport" => TRANSPORT_FAILED,
                _ => "The embedding provider returned an unusable response.",
            })
        })?;
        let raw_usage = reply.raw.get("usage").and_then(Value::as_object).cloned();
        let (usage, total_tokens) = application_usage(raw_usage.as_ref())?;
        Ok(EmbeddingOutput {
            vectors: reply
                .embeddings
                .into_iter()
                .map(|value| value.vec)
                .collect(),
            receipt: EmbeddingReceipt {
                model: reply
                    .model
                    .filter(|name| !name.is_empty())
                    .unwrap_or(requested_model),
                upstream_request_id: reply.response_id.or(reply.provider_request_id),
                total_tokens,
            },
            raw_usage,
            usage,
        })
    }
}

#[derive(Clone)]
struct EmbeddingsWire {
    endpoint: Url,
    model: String,
    authorization: Option<header::HeaderValue>,
    dimensions: Option<usize>,
    protocol: Protocol,
}

#[derive(Serialize)]
struct WireRequest<'a> {
    model: &'a str,
    input: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    dimensions: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    encoding_format: Option<&'static str>,
}

#[derive(Serialize)]
struct NativeHfRequest {
    inputs: Vec<String>,
}

impl Wire for EmbeddingsWire {
    type Op = Operation;
    type Payload = Encoded;
    type Frame = WireFrame;
    type Event = EmbeddingDocument;
    type Decoder<'id> = EmbeddingsDecoder;
    type Reassembler = Unreassembled;

    fn describe(&self) -> Descriptor<'_> {
        Descriptor::new(match self.protocol {
            Protocol::OpenAi => "openai-compatible",
            Protocol::HuggingFaceNative => "huggingface-inference",
            Protocol::HuggingFaceDeepInfra => "huggingface-deepinfra",
        })
        .model(self.model.as_str())
        .capabilities(
            Capabilities::embedding(usize::MAX, self.dimensions.unwrap_or(0))
                .declaring(self.dimensions),
        )
    }

    fn encode(&self, input: Vec<String>, _: Mode) -> Result<Encoded, EncodeError> {
        let body = match self.protocol {
            Protocol::HuggingFaceNative => serde_json::to_vec(&NativeHfRequest { inputs: input })?,
            protocol => serde_json::to_vec(&WireRequest {
                model: &self.model,
                input,
                dimensions: self.dimensions,
                encoding_format: matches!(protocol, Protocol::HuggingFaceDeepInfra)
                    .then_some("float"),
            })?,
        };
        let mut request =
            Request::post(self.endpoint.as_str()).header(header::CONTENT_TYPE, "application/json");
        if let Some(authorization) = &self.authorization {
            request = request.header(header::AUTHORIZATION, authorization.clone());
        }
        Ok(
            Encoded::new(request.body(Body::Bytes(body))?, Framing::Whole)
                .with_route(Some("/embeddings"))
                .with_request_id_header(Some("x-request-id")),
        )
    }

    fn decoder<'id>(&self) -> Self::Decoder<'id> {
        EmbeddingsDecoder {
            protocol: self.protocol,
        }
    }
}

#[derive(Deserialize)]
struct EmbeddingDocument {
    model: Option<String>,
    id: Option<String>,
    data: Option<Vec<WireVector>>,
    embedding: Option<Vec<f64>>,
    usage: Option<Value>,
}

#[derive(Deserialize)]
struct WireVector {
    index: Option<usize>,
    embedding: Vec<f64>,
}

struct EmbeddingsDecoder {
    protocol: Protocol,
}

impl<'id> Decoder<'id, Operation> for EmbeddingsDecoder {
    type Event = EmbeddingDocument;

    fn classify(&self, frame: WireFrame) -> WireEvent<Self::Event> {
        let frame = frame.as_str();
        let document = match self.protocol {
            Protocol::HuggingFaceNative => {
                serde_json::from_str::<Vec<Vec<f64>>>(&frame).map(|vectors| EmbeddingDocument {
                    model: None,
                    id: None,
                    embedding: None,
                    usage: None,
                    data: Some(
                        vectors
                            .into_iter()
                            .map(|embedding| WireVector {
                                index: None,
                                embedding,
                            })
                            .collect(),
                    ),
                })
            }
            _ => serde_json::from_str(&frame),
        };
        match document {
            Ok(document) => WireEvent::Known(document),
            Err(error) => WireEvent::Corrupt(error),
        }
    }

    fn decode(
        &mut self,
        document: EmbeddingDocument,
        mut out: Out<'id, Operation>,
    ) -> Result<Flow, ProviderError> {
        let EmbeddingDocument {
            model,
            id,
            data,
            embedding,
            usage,
        } = document;
        // Rig's stock OpenAI decoder pairs vectors positionally. Preserve
        // the provider's index so reordered items cannot change their input.
        let vectors = match (data, embedding) {
            (Some(items), _) => {
                let mut indexed = items
                    .into_iter()
                    .enumerate()
                    .map(|(position, item)| (item.index.unwrap_or(position), item.embedding))
                    .collect::<Vec<_>>();
                indexed.sort_unstable_by_key(|(index, _)| *index);
                if indexed
                    .iter()
                    .enumerate()
                    .any(|(position, (index, _))| *index != position)
                {
                    return Err(ProviderError::Response("Invalid embedding indexes.".into()));
                }
                indexed
                    .into_iter()
                    .map(|(_, vector)| vector)
                    .collect::<Vec<_>>()
            }
            (None, Some(vector)) => vec![vector],
            (None, None) => Vec::new(),
        };
        let width = vectors.first().map_or(0, Vec::len);
        if width == 0
            || vectors.iter().any(|vector| {
                vector.len() != width || vector.iter().any(|value| !value.is_finite())
            })
        {
            return Err(ProviderError::Response("Invalid embedding vectors.".into()));
        }
        let mut response = EmbeddingResponse::new(
            vectors
                .into_iter()
                .map(|vec| Embedding {
                    vec,
                    ..Default::default()
                })
                .collect(),
        );
        response.model = model;
        response.response_id = id;
        if let Some(usage) = usage.and_then(|usage| usage.as_object().cloned()) {
            response.usage = RigUsage::default();
            response.usage.input_tokens = count(&usage, "prompt_tokens", "input_tokens");
            response.usage.output_tokens = count(&usage, "completion_tokens", "output_tokens");
            out.raw(json!({"usage": usage}));
        }
        Ok(out.end(response))
    }
}

fn count(usage: &Map<String, Value>, first: &str, second: &str) -> Option<u64> {
    usage
        .get(first)
        .and_then(Value::as_u64)
        .or_else(|| usage.get(second).and_then(Value::as_u64))
}

fn application_usage(
    raw: Option<&Map<String, Value>>,
) -> Result<(Usage, Option<i32>), InferenceError> {
    let Some(raw) = raw else {
        return Ok((Usage::default(), None));
    };
    let input = count(raw, "prompt_tokens", "input_tokens");
    let output = count(raw, "completion_tokens", "output_tokens");
    let input_tokens = input.unwrap_or_default();
    let output_tokens = output.unwrap_or_default();
    if input_tokens.saturating_add(output_tokens) > i32::MAX as u64 {
        return Err(InferenceError::Provider("Invalid embedding usage."));
    }
    let total_tokens = raw
        .get("total_tokens")
        .and_then(Value::as_u64)
        .filter(|total| *total != 0)
        .map(i32::try_from)
        .transpose()
        .map_err(|_| InferenceError::Provider("Invalid embedding usage."))?;
    let cost = raw
        .get("cost")
        .and_then(|value| value.as_f64().or_else(|| value.as_str()?.parse().ok()))
        .filter(|cost: &f64| cost.is_finite() && *cost >= 0.0);
    Ok((
        Usage {
            input_tokens,
            output_tokens,
            token_quality: match (input, output) {
                (Some(_), _) => UsageQuality::Exact,
                (None, Some(_)) => UsageQuality::Partial,
                (None, None) => UsageQuality::Unknown,
            },
            cost: cost.unwrap_or_default(),
            cost_quality: if cost.is_some() {
                UsageQuality::Exact
            } else {
                UsageQuality::Unknown
            },
            ..Usage::default()
        },
        total_tokens,
    ))
}
