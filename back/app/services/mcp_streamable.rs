//! MCP requests for one configured HTTP endpoint.

use std::collections::BTreeSet;
use std::io::{BufRead, Read, Write};
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use galaris_runtime_protocol::{
    MAX_FRAME_BYTES,
    http_transport::{client_builder, endpoint, header_map},
    receive, send,
    sse::Decoder,
};
use reqwest::{
    Client, ClientBuilder, Response, StatusCode, Url,
    dns::{Name, Resolve, Resolving},
    header::{
        ACCEPT, ACCEPT_ENCODING, CONTENT_ENCODING, CONTENT_TYPE, HOST, HeaderMap, HeaderValue,
    },
};
use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};

#[path = "mcp_sse.rs"]
mod event_stream;
#[path = "mcp_stdio.rs"]
pub mod mcp_stdio;
#[path = "mcp_streamable_read.rs"]
pub(super) mod read_client;

const MODERN: &str = "2026-07-28";
const LEGACY: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const SESSION: &str = "mcp-session-id";
const VERSION: &str = "mcp-protocol-version";
const MAX_PAGE_BYTES: usize = 4 * 1024 * 1024;
const MAX_CATALOG_BYTES: usize = 4 * 1024 * 1024;
const MAX_TOOLS: usize = 2000;
const MAX_PAGES: usize = 32;
const MAX_CALL_REPLY_BYTES: usize = 15 * 1024 * 1024;
const PINNED_REPLY_BYTES: usize = 2 * 1024 * 1024;
const PINNED_CATALOG_BYTES: usize = 1024 * 1024;
const PINNED_CATALOG_TOOLS: usize = 500;
const PINNED_CATALOG_PAGES: usize = 10;
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Deserialize)]
struct Request {
    url: String,
    headers: Vec<(String, Vec<u8>)>,
    client_info: Value,
    capabilities: Value,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Transport {
    #[default]
    Streamable,
    Sse,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PinnedEndpoint {
    scheme: String,
    host: String,
    port: u16,
    address: IpAddr,
}

fn deserialize_pin<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Option<PinnedEndpoint>, D::Error> {
    PinnedEndpoint::deserialize(deserializer).map(Some)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DiscoveryRequest {
    url: String,
    headers: Vec<(String, Vec<u8>)>,
    client_info: Value,
    capabilities: Value,
    #[serde(default)]
    transport: Transport,
    #[serde(default, deserialize_with = "deserialize_pin")]
    pinned_endpoint: Option<PinnedEndpoint>,
}

struct NoDnsFallback;

impl Resolve for NoDnsFallback {
    fn resolve(&self, _: Name) -> Resolving {
        Box::pin(async { Err("DNS is disabled for pinned MCP discovery".into()) })
    }
}

impl PinnedEndpoint {
    fn bind(&self, client: ClientBuilder, url: &Url) -> Result<ClientBuilder> {
        let host = url.host_str().ok_or("missing MCP endpoint host")?;
        let host = host
            .strip_prefix('[')
            .and_then(|host| host.strip_suffix(']'))
            .unwrap_or(host);
        if self.scheme != url.scheme()
            || !self.host.eq_ignore_ascii_case(host)
            || Some(self.port) != url.port_or_known_default()
            || host.parse::<IpAddr>().is_ok_and(|ip| ip != self.address)
        {
            return Err("the MCP pin does not match the endpoint".into());
        }
        // The host owns destination admission. Preserve the URL so HTTP Host
        // and certificate validation still identify the admitted origin.
        Ok(client
            .dns_resolver(Arc::new(NoDnsFallback))
            .resolve(host, SocketAddr::new(self.address, self.port))
            .no_gzip()
            .no_brotli()
            .no_deflate()
            .no_zstd())
    }
}

enum Failure {
    Unsupported,
    Remote(&'static str),
    Http(StatusCode, &'static str),
}

impl From<&'static str> for Failure {
    fn from(message: &'static str) -> Self {
        Self::Remote(message)
    }
}

type Result<T> = std::result::Result<T, Failure>;

enum Mode {
    Modern,
    Initialize,
    Legacy(String, Option<HeaderValue>),
}

struct Remote {
    client: Client,
    url: Url,
    headers: HeaderMap,
    client_info: Value,
    capabilities: Value,
    pinned: bool,
}

impl Remote {
    async fn post(
        &self,
        mode: &Mode,
        method: &str,
        id: Option<u64>,
        params: Value,
    ) -> Result<Response> {
        self.post_with_headers(mode, method, id, params, HeaderMap::new())
            .await
    }

    async fn post_with_headers(
        &self,
        mode: &Mode,
        method: &str,
        id: Option<u64>,
        mut params: Value,
        extra: HeaderMap,
    ) -> Result<Response> {
        let mut headers = self.headers.clone();
        headers.extend(extra);
        match mode {
            Mode::Modern => {
                headers.insert(VERSION, HeaderValue::from_static(MODERN));
                headers.insert(
                    "mcp-method",
                    HeaderValue::from_str(method).map_err(|_| "invalid MCP method")?,
                );
                if method == "tools/call" {
                    let name = params["name"].as_str().ok_or("missing MCP tool name")?;
                    headers.insert(
                        "mcp-name",
                        HeaderValue::from_str(name).map_err(|_| "invalid MCP tool name")?,
                    );
                }
                if !params["_meta"].is_object() {
                    params["_meta"] = json!({});
                }
                let meta = &mut params["_meta"];
                meta["io.modelcontextprotocol/protocolVersion"] = json!(MODERN);
                meta["io.modelcontextprotocol/clientInfo"] = self.client_info.clone();
                meta["io.modelcontextprotocol/clientCapabilities"] = self.capabilities.clone();
            }
            Mode::Legacy(version, session) => {
                headers.insert(
                    VERSION,
                    HeaderValue::from_str(version).map_err(|_| "invalid MCP protocol version")?,
                );
                if let Some(session) = session {
                    headers.insert(SESSION, session.clone());
                }
            }
            Mode::Initialize => {}
        }
        let mut body = json!({"jsonrpc":"2.0","method":method,"params":params});
        if let Some(id) = id {
            body["id"] = json!(id);
        }
        let mut request = self
            .client
            .post(self.url.clone())
            .headers(headers)
            .json(&body);
        if !self.pinned && matches!(method, "initialize" | "notifications/initialized") {
            request = request.timeout(PROBE_TIMEOUT);
        }
        let response = request
            .send()
            .await
            .map_err(|_| "could not contact the MCP server")?;
        if self.pinned {
            if response.status().is_redirection() {
                return Err("pinned MCP discovery prohibits redirects".into());
            }
            if response
                .headers()
                .get_all(CONTENT_ENCODING)
                .iter()
                .any(|value| {
                    !value
                        .to_str()
                        .is_ok_and(|value| value.trim().eq_ignore_ascii_case("identity"))
                })
            {
                return Err("pinned MCP discovery prohibits response compression".into());
            }
        }
        Ok(response)
    }

    async fn probe_modern(&self) -> Result<bool> {
        let probe = self
            .post(&Mode::Modern, "server/discover", Some(1), json!({}))
            .await?;
        if probe.status().is_redirection() {
            return Err(Failure::Unsupported);
        }
        if probe.status().is_success() {
            let reply = self.rpc_response(probe, 1).await?;
            if let Some(result) = reply.get("result") {
                let Some(versions) = result["supportedVersions"].as_array() else {
                    return Err(Failure::Unsupported);
                };
                if versions.iter().any(|v| v == MODERN) {
                    return Ok(true);
                }
                if versions
                    .iter()
                    .any(|v| v.as_str().is_some_and(|v| LEGACY.contains(&v)))
                {
                    return Ok(false);
                }
                return Err(Failure::Unsupported);
            }
            if !matches!(reply["error"]["code"].as_i64(), Some(-32601 | -32022)) {
                return Err("MCP server refused discovery".into());
            }
        } else if !matches!(
            probe.status(),
            StatusCode::BAD_REQUEST
                | StatusCode::NOT_FOUND
                | StatusCode::METHOD_NOT_ALLOWED
                | StatusCode::UNSUPPORTED_MEDIA_TYPE
                | StatusCode::UNPROCESSABLE_ENTITY
        ) {
            return Err(Failure::Http(
                probe.status(),
                "MCP server refused discovery",
            ));
        }
        Ok(false)
    }

    async fn negotiate(&self) -> Result<Mode> {
        if self.probe_modern().await? {
            return Ok(Mode::Modern);
        }
        self.initialize_legacy().await
    }

    async fn initialize_legacy(&self) -> Result<Mode> {
        let response = self
            .post(
                &Mode::Initialize,
                "initialize",
                Some(2),
                json!({
                    "protocolVersion":LEGACY[0],
                    "clientInfo":self.client_info,
                    "capabilities":self.capabilities,
                }),
            )
            .await?;
        let session = response.headers().get(SESSION).cloned();
        let reply = self.rpc_response(response, 2).await?;
        let version = reply["result"]["protocolVersion"]
            .as_str()
            .ok_or("missing negotiated MCP version")?;
        if !LEGACY.contains(&version) {
            return Err(Failure::Unsupported);
        }
        let mode = Mode::Legacy(version.into(), session);
        let initialized = self
            .post(&mode, "notifications/initialized", None, json!({}))
            .await
            .and_then(|response| check_status(&response));
        if let Err(failure) = initialized {
            self.close(&mode).await;
            return Err(failure);
        }
        Ok(mode)
    }

    async fn close(&self, mode: &Mode) {
        if let Mode::Legacy(version, Some(session)) = mode {
            // Some 2025 servers omit DELETE support. Cleanup cannot replace the original outcome.
            let _ = self
                .client
                .delete(self.url.clone())
                .headers(self.headers.clone())
                .header(VERSION, version)
                .header(SESSION, session)
                .timeout(CLOSE_TIMEOUT)
                .send()
                .await;
        }
    }

    async fn catalogue(&self, mode: &Mode) -> Result<(Vec<Value>, bool)> {
        let mut tools = Vec::new();
        let mut cursors = BTreeSet::new();
        let mut bytes = 0;
        let mut params = json!({});
        let max_pages = if self.pinned {
            PINNED_CATALOG_PAGES
        } else {
            MAX_PAGES
        };
        for id in 3..3 + max_pages as u64 {
            let response = self.post(mode, "tools/list", Some(id), params).await?;
            let reply = self.rpc_response(response, id).await?;
            if reply["error"]["code"] == -32601 && id == 3 && !self.pinned {
                return Ok((tools, false));
            }
            let result = &reply["result"];
            let page = result["tools"].as_array().ok_or("invalid MCP tool page")?;
            let progress = add_page(
                &mut tools,
                &mut cursors,
                &mut bytes,
                page,
                result.get("nextCursor"),
                self.pinned,
            )?;
            match progress {
                PageProgress::Next(cursor) => params = json!({"cursor":cursor}),
                PageProgress::Complete => return Ok((tools, false)),
                PageProgress::Truncated => return Ok((tools, true)),
            }
        }
        if self.pinned {
            Ok((tools, true))
        } else {
            Err(Failure::Unsupported)
        }
    }

    async fn rpc_response(&self, response: Response, id: u64) -> Result<Value> {
        let max_bytes = if self.pinned {
            PINNED_REPLY_BYTES
        } else {
            MAX_PAGE_BYTES
        };
        read_reply(response, id, max_bytes, self.pinned, false, |_| Ok(())).await
    }
}

enum PageProgress {
    Complete,
    Next(String),
    Truncated,
}

fn add_page(
    tools: &mut Vec<Value>,
    cursors: &mut BTreeSet<String>,
    bytes: &mut usize,
    page: &[Value],
    next: Option<&Value>,
    pinned: bool,
) -> Result<PageProgress> {
    if !pinned && page.len() + tools.len() > MAX_TOOLS {
        return Err(Failure::Unsupported);
    }
    for tool in page {
        if !tool.is_object() {
            return Err("MCP catalogue contains an invalid tool".into());
        }
        *bytes += serde_json::to_vec(tool)
            .map_err(|_| "could not encode an MCP tool")?
            .len();
        if pinned && (*bytes > PINNED_CATALOG_BYTES || tools.len() == PINNED_CATALOG_TOOLS) {
            return Ok(PageProgress::Truncated);
        } else if *bytes > MAX_CATALOG_BYTES {
            return Err(Failure::Unsupported);
        }
        tools.push(tool.clone());
    }
    match next {
        None | Some(Value::Null) => Ok(PageProgress::Complete),
        Some(Value::String(cursor)) if pinned && cursor.is_empty() => Ok(PageProgress::Complete),
        Some(Value::String(cursor))
            if !cursor.is_empty() && cursor.len() <= 4096 && cursors.insert(cursor.clone()) =>
        {
            Ok(PageProgress::Next(cursor.clone()))
        }
        Some(Value::String(cursor)) if pinned && cursors.contains(cursor) => {
            Ok(PageProgress::Truncated)
        }
        _ => Err("MCP catalogue returned an invalid or repeated cursor".into()),
    }
}

fn check_status(response: &Response) -> Result<()> {
    if response.status().is_redirection() {
        return Err(Failure::Unsupported);
    }
    if !response.status().is_success() {
        return Err(Failure::Http(
            response.status(),
            "MCP server refused the catalogue request",
        ));
    }
    Ok(())
}

enum RpcMessage {
    Reply(Value),
    Notification(Value),
}

fn rpc_message(data: &[u8], id: u64) -> std::result::Result<RpcMessage, &'static str> {
    let message: Value =
        serde_json::from_slice(data).map_err(|_| "invalid MCP JSON-RPC response")?;
    if message["jsonrpc"] != "2.0" {
        return Err("invalid MCP JSON-RPC response");
    }
    if message.get("id").is_none() && message["method"].is_string() {
        return Ok(RpcMessage::Notification(message));
    }
    if message["id"] != id || (message.get("result").is_some() == message.get("error").is_some()) {
        return Err("the MCP response does not match the outstanding request");
    }
    Ok(RpcMessage::Reply(message))
}

async fn read_reply(
    mut response: Response,
    id: u64,
    max_bytes: usize,
    bound_event_stream: bool,
    allow_rpc_error: bool,
    mut notify: impl FnMut(&Value) -> std::result::Result<(), &'static str>,
) -> Result<Value> {
    let successful = response.status().is_success();
    if !allow_rpc_error || response.status().is_redirection() {
        check_status(&response)?;
    }
    let media = response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .unwrap_or_default()
        .trim();
    if successful && media.eq_ignore_ascii_case("text/event-stream") {
        let mut decoder = Decoder::default();
        let mut bytes = 0usize;
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| "MCP event stream was interrupted")?
        {
            if bound_event_stream {
                bytes = bytes.saturating_add(chunk.len());
                if bytes > max_bytes {
                    return Err("pinned MCP discovery exceeded the response byte limit".into());
                }
            }
            let mut matching = None;
            decoder.push(&chunk, |data, _| {
                if data.is_empty() {
                    return Ok(());
                }
                match rpc_message(data, id)? {
                    RpcMessage::Reply(message) => {
                        if matching.replace(message).is_some() {
                            return Err("duplicate MCP JSON-RPC reply");
                        }
                    }
                    RpcMessage::Notification(message) if matching.is_none() => notify(&message)?,
                    RpcMessage::Notification(_) => {}
                }
                Ok(())
            })?;
            if let Some(reply) = matching {
                return Ok(reply);
            }
        }
        decoder.finish()?;
    } else if media.eq_ignore_ascii_case("application/json") {
        let mut data = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| "MCP JSON response was interrupted")?
        {
            if data.len() + chunk.len() > max_bytes {
                if bound_event_stream {
                    return Err("pinned MCP discovery exceeded the response byte limit".into());
                }
                return Err(Failure::Unsupported);
            }
            data.extend_from_slice(&chunk);
        }
        if let RpcMessage::Reply(reply) = rpc_message(&data, id)?
            && (successful || reply.get("error").is_some())
        {
            return Ok(reply);
        }
    } else {
        return Err(Failure::Unsupported);
    }
    Err("MCP server returned no matching reply".into())
}

fn remote(request: Request, url: Url, client: Client, pinned: bool) -> Result<Remote> {
    let mut headers = header_map(request.headers)?;
    headers.insert(
        ACCEPT,
        HeaderValue::from_static("application/json, text/event-stream"),
    );
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    if pinned {
        headers.remove(HOST);
        headers.insert(ACCEPT_ENCODING, HeaderValue::from_static("identity"));
    }
    // Transport-selected fields must come from the negotiation.
    for name in [VERSION, SESSION, "mcp-method", "mcp-name", "content-length"] {
        headers.remove(name);
    }
    Ok(Remote {
        client,
        url,
        headers,
        client_info: request.client_info,
        capabilities: request.capabilities,
        pinned,
    })
}

async fn discover(request: DiscoveryRequest) -> Result<(bool, Vec<Value>, bool)> {
    let url = endpoint(&request.url)?;
    let pinned = request.pinned_endpoint.is_some();
    if pinned && request.transport == Transport::Sse {
        return Err("MCP pins require Streamable HTTP".into());
    }
    let request_timeout = if pinned {
        Duration::from_secs(15)
    } else if request.transport == Transport::Sse {
        Duration::from_secs(17)
    } else {
        PROBE_TIMEOUT
    };
    let mut client = client_builder()
        .connect_timeout(if pinned {
            request_timeout
        } else {
            Duration::from_secs(3)
        })
        .timeout(request_timeout);
    if let Some(pin) = request.pinned_endpoint {
        client = pin.bind(client, &url)?;
    }
    let client = client
        .build()
        .map_err(|_| "could not initialize the MCP HTTP client")?;
    let remote = remote(
        Request {
            url: request.url,
            headers: request.headers,
            client_info: request.client_info,
            capabilities: request.capabilities,
        },
        url,
        client,
        pinned,
    )?;
    if request.transport == Transport::Sse {
        return tokio::time::timeout(Duration::from_secs(17), event_stream::discover(&remote))
            .await
            .map_err(|_| Failure::Remote("MCP event stream catalogue timed out"))?;
    }
    let mode = remote.negotiate().await?;
    let result = if pinned {
        remote.catalogue(&mode).await
    } else {
        tokio::time::timeout(Duration::from_secs(12), remote.catalogue(&mode))
            .await
            .map_err(|_| Failure::Unsupported)
            .and_then(|result| result)
    };
    remote.close(&mode).await;
    let (tools, truncated) = result?;
    Ok((matches!(mode, Mode::Modern), tools, truncated))
}

pub fn discover_tools(
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> std::result::Result<(), &'static str> {
    // Deserialize the restricted discovery envelope directly, so duplicate
    // pin fields cannot be silently collapsed by an intermediate JSON map.
    let mut line = Vec::new();
    input
        .take(MAX_FRAME_BYTES)
        .read_until(b'\n', &mut line)
        .map_err(|_| "could not read turn frame")?;
    if !line.ends_with(b"\n") {
        return Err("missing or oversized turn frame");
    }
    let request = serde_json::from_slice(&line).map_err(|_| "invalid MCP catalogue request")?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "could not initialize the MCP runtime")?;
    let frame = match runtime.block_on(discover(request)) {
        Ok((modern, tools, truncated)) => {
            json!({"kind":"catalogue","modern":modern,"tools":tools,"truncated":truncated})
        }
        Err(Failure::Unsupported) => json!({"kind":"unsupported"}),
        Err(Failure::Remote(error)) => json!({"kind":"failed","reason":error}),
        Err(Failure::Http(status, error)) => {
            json!({"kind":"failed","reason":error,"status":status.as_u16()})
        }
    };
    send(output, frame)
}

#[derive(Deserialize)]
struct CallRequest {
    #[serde(flatten)]
    remote: Request,
    params: Value,
    param_headers: Vec<(String, Vec<u8>)>,
    read_timeout: f64,
    #[serde(default)]
    transport: Transport,
    #[serde(default, deserialize_with = "deserialize_pin")]
    pinned_endpoint: Option<PinnedEndpoint>,
}

async fn call_tool(
    request: CallRequest,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<Value> {
    if request.pinned_endpoint.is_some() {
        return Err("MCP pins are only supported for discovery".into());
    }
    let url = endpoint(&request.remote.url)?;
    let client = client_builder()
        .connect_timeout(Duration::from_secs(30))
        .read_timeout(
            Duration::try_from_secs_f64(request.read_timeout)
                .map_err(|_| "invalid MCP read timeout")?,
        )
        .build()
        .map_err(|_| "could not initialize the MCP HTTP client")?;
    let remote = remote(request.remote, url, client, false)?;
    if request.transport == Transport::Sse {
        return event_stream::invoke(&remote, request.params, input, output).await;
    }
    // The host may use its old client only while no tool call has been sent.
    let mode = match tokio::time::timeout(PROBE_TIMEOUT, remote.probe_modern()).await {
        Ok(Ok(true)) => Mode::Modern,
        Ok(Ok(false)) => match remote.initialize_legacy().await {
            Ok(mode) => mode,
            Err(_) => return Err(Failure::Unsupported),
        },
        _ => return Err(Failure::Unsupported),
    };
    let result = invoke_negotiated_tool(
        &remote,
        &mode,
        request.params,
        request.param_headers,
        input,
        output,
    )
    .await;
    remote.close(&mode).await;
    result
}

async fn invoke_negotiated_tool(
    remote: &Remote,
    mode: &Mode,
    params: Value,
    param_headers: Vec<(String, Vec<u8>)>,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<Value> {
    let mut headers = HeaderMap::new();
    let id = if matches!(mode, Mode::Modern) {
        for (name, value) in header_map(param_headers)? {
            if let Some(name) = name.filter(|name| name.as_str().starts_with("mcp-param-")) {
                headers.insert(name, value);
            }
        }
        2
    } else {
        // The continuation envelope belongs to modern MCP. Preserve the
        // compatibility client before dispatch if the caller supplied one.
        if has_modern_continuation(&params) {
            return Err(Failure::Unsupported);
        }
        3
    };
    if !dispatch_gate(input, output, matches!(mode, Mode::Legacy(_, Some(_))))? {
        return Ok(json!({"kind":"aborted"}));
    }
    let token = params["_meta"].get("progressToken").cloned();
    let response = remote
        .post_with_headers(mode, "tools/call", Some(id), params, headers)
        .await
        .map_err(submitted_failure)?;
    let reply = read_reply(response, id, MAX_CALL_REPLY_BYTES, false, true, |message| {
        report_progress(output, token.as_ref(), message)
    })
    .await
    .map_err(submitted_failure)?;
    result_frame(reply, matches!(mode, Mode::Legacy(..)))
}

fn has_modern_continuation(params: &Value) -> bool {
    params.get("inputResponses").is_some() || params.get("requestState").is_some()
}

fn dispatch_gate(input: &mut impl BufRead, output: &mut impl Write, legacy: bool) -> Result<bool> {
    send(output, json!({"kind":"ready","legacy_session":legacy}))?;
    match receive(input)?["kind"].as_str() {
        Some("dispatch") => Ok(true),
        Some("abort") => Ok(false),
        _ => Err("MCP dispatch was not confirmed".into()),
    }
}

fn report_progress(
    output: &mut impl Write,
    token: Option<&Value>,
    message: &Value,
) -> std::result::Result<(), &'static str> {
    if let Some(token) = token
        && message["method"] == "notifications/progress"
        && message["params"]["progressToken"] == *token
    {
        send(output, json!({"kind":"progress","params":message["params"]}))?;
    }
    Ok(())
}

fn result_frame(reply: Value, legacy: bool) -> Result<Value> {
    if legacy
        && reply["result"]
            .get("resultType")
            .is_some_and(|kind| kind != "complete")
    {
        return Err(submitted_failure(Failure::Unsupported));
    }
    // Leave room for the IPC envelope even when the response arrived over SSE.
    let result = if let Some(error) = reply.get("error") {
        json!({"kind":"rpc_error","error":error})
    } else {
        json!({"kind":"result","result":reply["result"]})
    };
    if serde_json::to_vec(&result)
        .map_err(|_| "invalid MCP call result")?
        .len()
        > MAX_CALL_REPLY_BYTES
    {
        return Err("MCP call response is too large".into());
    }
    Ok(result)
}

fn submitted_failure(failure: Failure) -> Failure {
    match failure {
        Failure::Unsupported => {
            Failure::Remote("unsupported response to an already submitted MCP call")
        }
        failure => failure,
    }
}

pub fn invoke_tool(
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> std::result::Result<(), &'static str> {
    let request =
        serde_json::from_value(receive(input)?).map_err(|_| "invalid MCP call request")?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "could not initialize the MCP runtime")?;
    let frame = match runtime.block_on(call_tool(request, input, output)) {
        Ok(reply) => reply,
        Err(Failure::Unsupported) => json!({"kind":"unsupported"}),
        Err(Failure::Remote(error)) => json!({"kind":"failed","reason":error}),
        Err(Failure::Http(status, error)) => {
            json!({"kind":"failed","reason":error,"status":status.as_u16()})
        }
    };
    send(output, frame)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::BufReader;
    use std::net::TcpListener;

    fn discovery_request(address: SocketAddr) -> Value {
        json!({
            "url": format!("http://mcp-pinned.test:{}/rpc", address.port()),
            "headers": [["host", b"not-the-origin.test"]],
            "client_info": {},
            "capabilities": {},
            "pinned_endpoint": {
                "scheme": "http",
                "host": "mcp-pinned.test",
                "port": address.port(),
                "address": address.ip(),
            },
        })
    }

    fn run_discovery(request: Value) -> std::result::Result<Value, &'static str> {
        let bytes = format!("{request}\n").into_bytes();
        let mut output = Vec::new();
        discover_tools(&mut bytes.as_slice(), &mut output)?;
        serde_json::from_slice(&output).map_err(|_| "invalid discovery result")
    }

    // Test against real socket IO without relying on DNS, an external
    // server, or extra dependencies.
    fn run_pinned_fixture(
        replies: Vec<(&'static str, &'static str, Value)>,
    ) -> (Value, Vec<(Vec<String>, Value)>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let mut observed = Vec::new();
            for (status, extra_headers, body) in replies {
                let deadline = std::time::Instant::now() + PROBE_TIMEOUT;
                let mut stream = loop {
                    match listener.accept() {
                        Ok((stream, _)) => break stream,
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            assert!(
                                std::time::Instant::now() < deadline,
                                "MCP request never arrived"
                            );
                            std::thread::park_timeout(Duration::from_millis(5));
                        }
                        Err(error) => panic!("could not accept MCP request: {error}"),
                    }
                };
                stream.set_read_timeout(Some(PROBE_TIMEOUT)).unwrap();
                stream.set_write_timeout(Some(PROBE_TIMEOUT)).unwrap();
                let mut request = BufReader::new(&mut stream);
                let mut headers = Vec::new();
                loop {
                    let mut line = String::new();
                    assert!(request.read_line(&mut line).unwrap() > 0);
                    let line = line.trim_end();
                    if line.is_empty() {
                        break;
                    }
                    headers.push(line.to_owned());
                }
                let length = headers
                    .iter()
                    .filter_map(|line| line.split_once(':'))
                    .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                    .map(|(_, length)| length.trim().parse::<usize>().unwrap())
                    .unwrap();
                let mut bytes = vec![0; length];
                request.read_exact(&mut bytes).unwrap();
                observed.push((headers, serde_json::from_slice(&bytes).unwrap()));
                let body = body.to_string();
                write!(stream, "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{extra_headers}\r\n{body}", body.len()).unwrap();
            }
            observed
        });
        let result = run_discovery(discovery_request(address)).unwrap();
        let observed = server.join().unwrap();
        (result, observed)
    }

    #[test]
    fn pinned_discovery_preserves_the_original_http_authority() {
        let (result, observed) = run_pinned_fixture(vec![
            (
                "200 OK",
                "",
                json!({"jsonrpc":"2.0","id":1,"result":{"supportedVersions":[MODERN]}}),
            ),
            (
                "200 OK",
                "",
                json!({"jsonrpc":"2.0","id":3,"result":{"tools":[{"name":"synthetic"}]}}),
            ),
        ]);
        assert_eq!(
            result,
            json!({"kind":"catalogue","modern":true,"tools":[{"name":"synthetic"}],"truncated":false})
        );
        let expected = ["server/discover", "tools/list"];
        for ((headers, message), method) in observed.iter().zip(expected) {
            assert_eq!(message["method"], method);
            assert_eq!(headers[0], "POST /rpc HTTP/1.1");
            let authority = headers
                .iter()
                .filter_map(|line| line.split_once(':'))
                .find(|(name, _)| name.eq_ignore_ascii_case("host"))
                .unwrap()
                .1;
            assert!(authority.trim().starts_with("mcp-pinned.test:"));
            assert!(
                headers
                    .iter()
                    .any(|line| line.eq_ignore_ascii_case("accept-encoding: identity"))
            );
        }
    }

    #[test]
    fn rejects_redirects_and_compressed_responses_for_pinned_discovery() {
        let examples = [
            ("302 Found", "Location: /different\r\n", "redirects"),
            ("200 OK", "Content-Encoding: gzip\r\n", "compression"),
        ];
        for (status, headers, reason) in examples {
            let (result, _) = run_pinned_fixture(vec![(status, headers, json!({}))]);
            assert_eq!(result["kind"], "failed");
            assert!(result["reason"].as_str().unwrap().ends_with(reason));
        }
    }

    #[test]
    fn refuses_ambiguous_pin_options_without_opening_a_connection() {
        let address = "127.0.0.1:8765".parse::<SocketAddr>().unwrap();
        let mut request = discovery_request(address);
        request["pinned_endpoint"]["port"] = json!(8766);
        assert_eq!(
            run_discovery(request).unwrap()["reason"],
            "the MCP pin does not match the endpoint"
        );

        let mut request = discovery_request(address);
        request["url"] = json!("http://127.0.0.1:8765/rpc");
        request["pinned_endpoint"]["host"] = json!("127.0.0.1");
        request["pinned_endpoint"]["address"] = json!("127.0.0.2");
        assert_eq!(
            run_discovery(request).unwrap()["reason"],
            "the MCP pin does not match the endpoint"
        );

        let mut request = discovery_request(address);
        request["pinned_endpoint"] = Value::Null;
        assert!(run_discovery(request).is_err());
        let mut request = discovery_request(address);
        request["pinned_endpoinnt"] = request
            .as_object_mut()
            .unwrap()
            .remove("pinned_endpoint")
            .unwrap();
        assert!(run_discovery(request).is_err());
        let valid = discovery_request(address);
        let duplicate = format!(
            "{{\"pinned_endpoint\":{},{}\n",
            valid["pinned_endpoint"],
            valid.to_string().trim_start_matches('{'),
        );
        assert!(discover_tools(&mut duplicate.as_bytes(), &mut Vec::new()).is_err());

        let mut request = discovery_request(address);
        request["params"] = json!({});
        request["param_headers"] = json!([]);
        request["read_timeout"] = json!(5);
        let bytes = format!("{request}\n").into_bytes();
        let mut output = Vec::new();
        invoke_tool(&mut bytes.as_slice(), &mut output).unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&output).unwrap()["reason"],
            "MCP pins are only supported for discovery",
        );
    }

    #[test]
    fn refuses_repeated_cursors_and_replies_for_other_requests() {
        let mut tools = Vec::new();
        let mut cursors = BTreeSet::new();
        let mut bytes = 0;
        let next = json!("position");
        assert!(
            add_page(
                &mut tools,
                &mut cursors,
                &mut bytes,
                &[],
                Some(&next),
                false
            )
            .is_ok()
        );
        assert!(
            add_page(
                &mut tools,
                &mut cursors,
                &mut bytes,
                &[],
                Some(&next),
                false
            )
            .is_err()
        );
        assert!(rpc_message(br#"{"jsonrpc":"2.0","id":9,"result":{}}"#, 8).is_err());
    }
}
