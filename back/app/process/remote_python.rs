//! HTTPS transport for the external Process Python supervisor. This module
//! executes no script and never brokers a capability on its own.

use std::time::Duration;

use galaris_runtime_protocol::http_transport::client_builder;
use reqwest::{
    Certificate, Client, Method, Url,
    header::{self, HeaderValue},
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

const MAX_SOURCE_CHARS: usize = 200_000;
pub(crate) const MAX_MESSAGE: usize = 2_000_000;
const DEADLINE: Duration = Duration::from_secs(4);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Fault {
    RemotePythonUnavailable,
    RemotePythonUnreachable,
    RemotePythonProtocol,
    RemotePythonTimeout,
    IsolatedCodeFailed,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Queued,
    Running,
    Success,
    Error,
    Cancelled,
    Unknown,
}

impl Status {
    pub fn terminal(self) -> bool {
        matches!(self, Self::Success | Self::Error | Self::Cancelled)
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CapabilityCall {
    pub(crate) id: String,
    pub(crate) handle: String,
    pub(crate) arguments: Map<String, Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    invocation_id: String,
    status: Status,
    #[serde(default)]
    stopped: bool,
    #[serde(default)]
    result: Map<String, Value>,
    #[serde(default)]
    diagnostic: String,
    #[serde(default)]
    capability_call: Option<CapabilityCall>,
}

pub struct Observation {
    pub status: Status,
    pub stopped: bool,
    pub result: Map<String, Value>,
    pub(crate) capability_call: Option<CapabilityCall>,
}

#[derive(Serialize)]
struct Invocation<'a> {
    phase: &'static str,
    source: &'a str,
    values: &'a Map<String, Value>,
    handles: &'a Map<String, Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Endpoint {
    origin: String,
    token: String,
    #[serde(default)]
    ca_certificate_pem: Option<String>,
}

pub struct RemotePythonRunner {
    client: Client,
    origin: Url,
    identity: String,
    authorization: HeaderValue,
}

impl RemotePythonRunner {
    pub fn new(origin: &str, token: &str) -> Result<Self, Fault> {
        Self::connect(origin, token, None)
    }

    /// Application bootstrap owns this deployment configuration. HTTP clients
    /// can select neither the remote origin nor its credentials.
    pub fn from_environment() -> Option<Self> {
        let origin = std::env::var("PROCESS_PYTHON_RUNNER_URL").ok()?;
        let token = std::env::var("PROCESS_PYTHON_RUNNER_TOKEN").ok()?;
        Self::new(&origin, &token).ok()
    }

    pub(crate) fn from_endpoint(endpoint: Endpoint) -> Result<Self, Fault> {
        Self::connect(
            &endpoint.origin,
            &endpoint.token,
            endpoint.ca_certificate_pem.as_deref(),
        )
    }

    fn connect(origin: &str, token: &str, certificate: Option<&str>) -> Result<Self, Fault> {
        let invalid = Fault::RemotePythonUnavailable;
        // Check the configured spelling before URL normalization can turn
        // path components, empty user information or backslashes into an origin.
        let (scheme, tail) = origin.split_once("://").ok_or(invalid)?;
        let authority = tail.strip_suffix('/').unwrap_or(tail);
        if !scheme.eq_ignore_ascii_case("https")
            || authority.is_empty()
            || authority.contains(['/', '@', '?', '#', '\\'])
            || authority
                .chars()
                .any(|character| character.is_whitespace() || character.is_control())
            || token.len() < 32
            || !token.bytes().all(|byte| byte.is_ascii_graphic())
        {
            return Err(invalid);
        }
        let url = Url::parse(origin).map_err(|_| invalid)?;
        if !url.has_host() || url.path() != "/" {
            return Err(invalid);
        }
        let mut builder = client_builder()
            .no_proxy()
            .https_only(true)
            .no_gzip()
            .no_brotli()
            .no_deflate()
            .no_zstd()
            .timeout(DEADLINE);
        if let Some(pem) = certificate {
            let root = Certificate::from_pem(pem.as_bytes()).map_err(|_| invalid)?;
            builder = builder
                .tls_built_in_root_certs(false)
                .add_root_certificate(root);
        }
        let client = builder.build().map_err(|_| invalid)?;
        let mut authorization =
            HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| invalid)?;
        authorization.set_sensitive(true);
        Ok(Self {
            client,
            origin: url,
            // Match the existing Process job identity exactly, including an
            // explicitly configured default port or case in the origin.
            identity: format!(
                "{:x}",
                Sha256::digest(origin.trim_end_matches('/').as_bytes())
            ),
            authorization,
        })
    }

    pub fn identity(&self) -> &str {
        &self.identity
    }

    pub(crate) async fn submit(
        &self,
        id: &str,
        source: &str,
        values: &Map<String, Value>,
        handles: &Map<String, Value>,
    ) -> Result<Observation, Fault> {
        if source.chars().count() > MAX_SOURCE_CHARS {
            return Err(Fault::IsolatedCodeFailed);
        }
        let payload = serde_json::to_vec(&Invocation {
            phase: "activity",
            source,
            values,
            handles,
        })
        .map_err(|_| Fault::IsolatedCodeFailed)?;
        if payload.len() > MAX_MESSAGE {
            return Err(Fault::IsolatedCodeFailed);
        }
        self.request(Method::PUT, id, None, Some(payload)).await
    }

    pub(crate) async fn observe(&self, id: &str) -> Result<Observation, Fault> {
        self.request(Method::GET, id, None, None).await
    }

    pub(crate) async fn cancel(&self, id: &str) -> Result<Observation, Fault> {
        self.request(Method::DELETE, id, None, None).await
    }

    pub(crate) async fn reply(
        &self,
        id: &str,
        call_id: &str,
        reply: &Value,
    ) -> Result<Observation, Fault> {
        let payload = serde_json::to_vec(reply).map_err(|_| Fault::RemotePythonProtocol)?;
        if payload.len() > MAX_MESSAGE {
            return Err(Fault::RemotePythonProtocol);
        }
        self.request(Method::PUT, id, Some(call_id), Some(payload))
            .await
    }

    async fn request(
        &self,
        method: Method,
        id: &str,
        call_id: Option<&str>,
        payload: Option<Vec<u8>>,
    ) -> Result<Observation, Fault> {
        use Fault::{RemotePythonProtocol as Invalid, RemotePythonUnreachable as Unreachable};
        if !canonical_id(id) || call_id.is_some_and(|call| !canonical_id(call)) {
            return Err(Invalid);
        }
        let path = match call_id {
            Some(call) => format!("/v1/invocations/{id}/calls/{call}"),
            None => format!("/v1/invocations/{id}"),
        };
        let url = self.origin.join(&path).map_err(|_| Invalid)?;
        let mut request = self
            .client
            .request(method, url)
            .header(header::AUTHORIZATION, self.authorization.clone())
            .header(header::ACCEPT_ENCODING, "identity");
        if let Some(payload) = payload {
            request = request
                .header(header::CONTENT_TYPE, "application/json")
                .body(payload);
        }
        let mut response = request.send().await.map_err(|_| Unreachable)?;
        if !response.status().is_success() {
            return Err(
                if matches!(response.status().as_u16(), 429 | 502 | 503 | 504) {
                    Unreachable
                } else {
                    Invalid
                },
            );
        }
        if response
            .headers()
            .get(header::CONTENT_ENCODING)
            .is_some_and(|value| value != "identity")
            || response
                .content_length()
                .is_some_and(|length| length > MAX_MESSAGE as u64)
        {
            return Err(Invalid);
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| Unreachable)? {
            if chunk.len() > MAX_MESSAGE - bytes.len() {
                return Err(Invalid);
            }
            bytes.extend_from_slice(&chunk);
        }
        let receipt: Receipt = serde_json::from_slice(&bytes).map_err(|_| Invalid)?;
        if receipt.invocation_id != id
            || receipt.diagnostic.chars().count() > 2000
            || receipt.stopped && !receipt.status.terminal()
            || receipt.capability_call.as_ref().is_some_and(|call| {
                receipt.status != Status::Running
                    || receipt.stopped
                    || !canonical_id(&call.id)
                    || !canonical_id(&call.handle)
            })
        {
            return Err(Invalid);
        }
        // Do not surface the supervisor's diagnostics. A capability frame
        // remains private to the authoritative Process broker.
        Ok(Observation {
            status: receipt.status,
            stopped: receipt.stopped,
            result: receipt.result,
            capability_call: receipt.capability_call,
        })
    }
}

pub(crate) fn canonical_id(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                byte.is_ascii_digit() || matches!(byte, b'a'..=b'f')
            }
        })
}
