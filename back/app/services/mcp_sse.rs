//! Legacy MCP over a GET event stream and a same-origin POST endpoint.

use super::{
    ACCEPT, BTreeSet, BufRead, CONTENT_ENCODING, CONTENT_TYPE, Decoder, Duration, Failure,
    HeaderValue, LEGACY, MAX_PAGES, PINNED_CATALOG_PAGES, PINNED_REPLY_BYTES, PROBE_TIMEOUT,
    PageProgress, Remote, Response, Result, RpcMessage, Url, Value, Write, add_page, dispatch_gate,
    has_modern_continuation, json, report_progress, result_frame, rpc_message, submitted_failure,
};
use reqwest::header::SET_COOKIE;
use std::collections::VecDeque;

const SSE: &str = "text/event-stream";
const MAX_ENDPOINT_BYTES: usize = 4096;

type Event = (Vec<u8>, Vec<u8>);

struct EventStream {
    response: Response,
    decoder: Decoder,
    pending: VecDeque<Event>,
    remaining_bytes: Option<usize>,
}

impl EventStream {
    async fn next(&mut self) -> Result<Event> {
        while self.pending.is_empty() {
            let Some(chunk) = self
                .response
                .chunk()
                .await
                .map_err(|_| "MCP event stream was interrupted")?
            else {
                self.decoder.finish()?;
                return Err("MCP event stream closed before the expected reply".into());
            };
            if let Some(remaining) = &mut self.remaining_bytes {
                *remaining = remaining
                    .checked_sub(chunk.len())
                    .ok_or("MCP event stream exceeded the session byte limit")?;
            }
            self.decoder.push(&chunk, |data, event| {
                if event == b"endpoint" || (!data.is_empty() && matches!(event, b"" | b"message")) {
                    if self.pending.len() == 1024 {
                        return Err("MCP event stream exceeded the queued event limit");
                    }
                    self.pending.push_back((event.to_vec(), data.to_vec()));
                }
                Ok(())
            })?;
        }
        self.pending
            .pop_front()
            .ok_or_else(|| "missing MCP event".into())
    }

    async fn reply(
        &mut self,
        id: u64,
        mut notify: impl FnMut(&Value) -> std::result::Result<(), &'static str>,
    ) -> Result<Value> {
        loop {
            let (event, data) = self.next().await?;
            if event == b"endpoint" {
                return Err("MCP event stream replaced its session endpoint".into());
            }
            match rpc_message(&data, id)? {
                RpcMessage::Reply(reply) => return Ok(reply),
                RpcMessage::Notification(message) => notify(&message)?,
            }
        }
    }
}

fn message_endpoint(configured: &Url, endpoint: &[u8]) -> Result<Url> {
    if endpoint.is_empty()
        || endpoint.len() > MAX_ENDPOINT_BYTES
        || endpoint
            .iter()
            .any(|byte| byte.is_ascii_control() || *byte == b' ')
    {
        return Err("invalid MCP event stream endpoint".into());
    }
    let endpoint =
        std::str::from_utf8(endpoint).map_err(|_| "invalid MCP event stream endpoint")?;
    let target = configured
        .join(endpoint)
        .map_err(|_| "invalid MCP event stream endpoint")?;
    if target.origin() != configured.origin()
        || !target.username().is_empty()
        || target.password().is_some()
        || target.fragment().is_some()
    {
        return Err("MCP event stream endpoint is outside its configured origin".into());
    }
    Ok(target)
}

pub(super) struct Session {
    target: Url,
    stream: EventStream,
}

impl Session {
    pub(super) async fn open(remote: &Remote) -> Result<Self> {
        let mut headers = remote.headers.clone();
        headers.insert(ACCEPT, HeaderValue::from_static(SSE));
        headers.insert("cache-control", HeaderValue::from_static("no-cache"));
        headers.remove(CONTENT_TYPE);
        let response = remote
            .client
            .get(remote.url.clone())
            .headers(headers)
            .send()
            .await
            .map_err(|_| "could not open the MCP event stream")?;
        let status = response.status();
        if status.is_redirection() {
            return Err("MCP event stream redirects are prohibited".into());
        }
        if matches!(status.as_u16(), 404 | 405 | 406 | 415) {
            return Err(Failure::Unsupported);
        }
        if !status.is_success() {
            return Err(Failure::Http(status, "MCP server refused the event stream"));
        }
        // The compatibility client retains HTTP cookies. Do not start a
        // negotiation that we cannot carry into its authorized POST.
        if response.headers().contains_key(SET_COOKIE) {
            return Err(Failure::Unsupported);
        }
        if remote.pinned
            && response
                .headers()
                .get_all(CONTENT_ENCODING)
                .iter()
                .any(|value| {
                    !value
                        .to_str()
                        .is_ok_and(|value| value.trim().eq_ignore_ascii_case("identity"))
                })
        {
            return Err(Failure::Unsupported);
        }
        if !response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split(';').next())
            .is_some_and(|media| media.trim().eq_ignore_ascii_case(SSE))
        {
            return Err(Failure::Unsupported);
        }
        let mut stream = EventStream {
            response,
            decoder: Decoder::default(),
            pending: VecDeque::new(),
            remaining_bytes: remote.pinned.then_some(PINNED_REPLY_BYTES),
        };
        let (event, data) = stream.next().await?;
        if event != b"endpoint" {
            return Err("MCP event stream did not announce a session endpoint".into());
        }
        let target = message_endpoint(&remote.url, &data)?;
        let mut session = Self { target, stream };
        let reply = session
            .exchange(
                remote,
                "initialize",
                1,
                json!({
                    "protocolVersion":LEGACY[0],
                    "clientInfo":remote.client_info,
                    "capabilities":remote.capabilities,
                }),
                |_| Ok(()),
            )
            .await?;
        if !reply["result"]["protocolVersion"]
            .as_str()
            .is_some_and(|version| LEGACY.contains(&version))
        {
            return Err(Failure::Unsupported);
        }
        post(
            remote,
            &session.target,
            "notifications/initialized",
            None,
            json!({}),
        )
        .await?;
        Ok(session)
    }

    pub(super) async fn exchange(
        &mut self,
        remote: &Remote,
        method: &str,
        id: u64,
        params: Value,
        notify: impl FnMut(&Value) -> std::result::Result<(), &'static str>,
    ) -> Result<Value> {
        // A server can publish its reply before acknowledging the POST. Keep
        // reading that same stream while the POST is in flight.
        let ((), reply) = tokio::try_join!(
            post(remote, &self.target, method, Some(id), params),
            self.stream.reply(id, notify),
        )?;
        Ok(reply)
    }

    pub(super) async fn catalogue(&mut self, remote: &Remote) -> Result<(Vec<Value>, bool)> {
        let mut tools = Vec::new();
        let mut cursors = BTreeSet::new();
        let mut bytes = 0;
        let mut params = json!({});
        let max_pages = if remote.pinned {
            PINNED_CATALOG_PAGES
        } else {
            MAX_PAGES
        };
        for id in 2..2 + max_pages as u64 {
            let reply = self
                .exchange(remote, "tools/list", id, params, |_| Ok(()))
                .await?;
            if reply["error"]["code"] == -32601 && id == 2 {
                return Ok((tools, false));
            }
            let result = &reply["result"];
            let page = result["tools"].as_array().ok_or("invalid MCP tool page")?;
            let next = add_page(
                &mut tools,
                &mut cursors,
                &mut bytes,
                page,
                result.get("nextCursor"),
                remote.pinned,
            )
            .map_err(|failure| match failure {
                Failure::Unsupported => {
                    Failure::Remote("MCP event stream catalogue exceeded its size limit")
                }
                other => other,
            })?;
            match next {
                PageProgress::Next(cursor) => params = json!({"cursor":cursor}),
                PageProgress::Complete => return Ok((tools, false)),
                PageProgress::Truncated => return Ok((tools, true)),
            }
        }
        Err("MCP event stream catalogue exceeded the page limit".into())
    }
}

async fn post(
    remote: &Remote,
    url: &Url,
    method: &str,
    id: Option<u64>,
    params: Value,
) -> Result<()> {
    let mut body = json!({"jsonrpc":"2.0","method":method,"params":params});
    if let Some(id) = id {
        body["id"] = json!(id);
    }
    let response = remote
        .client
        .post(url.clone())
        .headers(remote.headers.clone())
        .json(&body)
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .map_err(|_| "could not submit the MCP event stream message")?;
    let status = response.status();
    if status.is_redirection() {
        return Err("MCP event stream message redirects are prohibited".into());
    }
    if !status.is_success() {
        return Err(Failure::Http(
            status,
            "MCP server refused the event stream message",
        ));
    }
    if method != "tools/call" && response.headers().contains_key(SET_COOKIE) {
        return Err(Failure::Unsupported);
    }
    Ok(())
}

pub(super) async fn discover(remote: &Remote) -> Result<(bool, Vec<Value>, bool)> {
    let mut session = tokio::time::timeout(PROBE_TIMEOUT, Session::open(remote))
        .await
        .map_err(|_| Failure::Unsupported)??;
    let (tools, truncated) = session.catalogue(remote).await?;
    Ok((false, tools, truncated))
}

pub(super) async fn invoke(
    remote: &Remote,
    params: Value,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<Value> {
    if has_modern_continuation(&params) {
        return Err(Failure::Unsupported);
    }
    let mut session = tokio::time::timeout(PROBE_TIMEOUT, Session::open(remote))
        .await
        .map_err(|_| Failure::Unsupported)??;
    if !dispatch_gate(input, output, true)? {
        return Ok(json!({"kind":"aborted"}));
    }
    let token = params["_meta"].get("progressToken").cloned();
    let reply = session
        .exchange(remote, "tools/call", 2, params, |message| {
            report_progress(output, token.as_ref(), message)
        })
        .await
        .map_err(submitted_failure)?;
    result_frame(reply, true)
}
