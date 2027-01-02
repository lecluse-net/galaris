//! OpenAI-compatible embedding calls through Rig's buffered operation.

use axum::http::header;
use rig_core::{driver::Model, embeddings::EmbeddingResponse, error::ProviderError};
use rig_reqwest::ReqwestClient;
use galaris_app_inference::embedding_wire::{EmbeddingsWire, Protocol, token_count};
use serde_json::{Map, Value, json};
use url::Url;

use crate::app::inference::contracts::{InferenceError, Usage, UsageQuality};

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

pub(in crate::app::inference) struct EmbeddingReceipt {
    pub model: String,
    pub upstream_request_id: Option<String>,
    pub total_tokens: Option<i32>,
}

pub(crate) struct EmbeddingDriver {
    backend: EmbeddingBackend,
    dimensions: Option<usize>,
}

enum EmbeddingBackend {
    OpenAi(EmbeddingsWire, ReqwestClient),
    Routed(Box<dyn EmbeddingRoute>),
}

pub(crate) type Factory = fn(String, &str, Option<usize>) -> Result<EmbeddingDriver, InferenceError>;

pub(super) fn factory(code: Option<&str>, base: &str) -> Option<Factory> {
    let profile = match code {
        Some(code) => crate::app::llm::provider_catalog::by_code(code),
        None => crate::app::llm::provider_catalog::PROFILES.iter().copied().find(|p| (crate::app::inference::adapters::by_code(Some(p.code)).embedding_match)(base)),
    }?;
    crate::app::inference::adapters::registration(Some(profile.code))?.embeddings
}

#[async_trait::async_trait]
pub(crate) trait EmbeddingRoute: Send + Sync {
    async fn execute(self: Box<Self>, texts: Vec<String>, dimensions: Option<usize>)
        -> Result<(Result<EmbeddingResponse, ProviderError>, String), InferenceError>;
}

impl EmbeddingDriver {
    pub fn new(
        base_url: &str,
        model: String,
        api_key: String,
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
        endpoint.set_path(&format!("{path}/embeddings"));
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
                    protocol: Protocol { name: "openai-compatible", matrix: false, encoding: None },
                },
                super::transport::provider_transport()?,
            ),
            dimensions,
        })
    }

    pub(crate) fn routed(route: impl EmbeddingRoute + 'static, dimensions: Option<usize>) -> Self {
        Self { backend: EmbeddingBackend::Routed(Box::new(route)), dimensions }
    }

    pub(super) async fn run(self, batch: EmbeddingBatch) -> Result<EmbeddingOutput, InferenceError> {
        let mut diagnostic = Value::Null;
        self.run_traced(batch, &mut diagnostic).await
    }

    pub(super) async fn run_traced(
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
            EmbeddingBackend::Routed(route) => route.execute(batch.texts, batch.dimensions).await?,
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

fn application_usage(
    raw: Option<&Map<String, Value>>,
) -> Result<(Usage, Option<i32>), InferenceError> {
    let Some(raw) = raw else {
        return Ok((Usage::default(), None));
    };
    let input = token_count(raw, "prompt_tokens", "input_tokens");
    let output = token_count(raw, "completion_tokens", "output_tokens");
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
