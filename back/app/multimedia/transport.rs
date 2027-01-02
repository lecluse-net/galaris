//! Paid provider requests are never automatically repeated.

use serde_json::Value;
use url::Url;

use super::contracts::{ArtifactSource, ExchangeError};
use galaris_app_llm::provider_resources;

pub struct Transport {
    client: reqwest::Client,
    base: Url,
    credential: String,
}

impl Transport {
    pub fn new(base: &str, credential: String) -> Result<Self, ExchangeError> {
        let base =
            provider_resources::safe_endpoint(base).map_err(|_| ExchangeError::InvalidRequest)?;
        let client = provider_resources::client().map_err(|_| ExchangeError::Unavailable)?;
        Ok(Self {
            client,
            base,
            credential,
        })
    }

    pub async fn json(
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

    pub async fn binary(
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

pub async fn read_body(mut response: reqwest::Response) -> Result<Vec<u8>, ExchangeError> {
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

pub fn identifier(raw: &Value) -> Option<&str> {
    // The provider task id is a URL query value and lives in JSONB. It is
    // distinct from the varchar(255) track id of an output receipt.
    raw.as_str()
        .filter(|id| !id.is_empty() && !id.contains('\0'))
}

pub fn cost(value: &Value) -> Option<f64> {
    value.as_f64().filter(|n| n.is_finite() && *n >= 0.0)
}

pub fn public_artifact(value: &Value) -> Result<ArtifactSource, ExchangeError> {
    let url = Url::parse(value.as_str().ok_or(ExchangeError::InvalidOutput)?)
        .map_err(|_| ExchangeError::InvalidOutput)?;
    super::download::validate(&url)?;
    Ok(ArtifactSource::PublicUrl(url))
}
