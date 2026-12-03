//! A single text turn using a request authorized by the Galaris gateway.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::time::Duration;

use reqwest::{
    Url,
    blocking::{Client, Response},
    redirect::Policy,
};
use serde::{Deserialize, Serialize};

use crate::chat_stream;

const MAX_TEXT_BYTES: u64 = 1024 * 1024;
const MAX_REQUEST_BYTES: u64 = 16 * MAX_TEXT_BYTES;
pub(crate) const MAX_STREAM_BYTES: u64 = 16 * MAX_TEXT_BYTES;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum StreamMode {
    Text,
    Protocol,
    Responses,
}

#[derive(Deserialize)]
struct ChatRequest {
    url: String,
    authorization: Option<String>,
    bridge_headers: Option<BridgedResponsesHeaders>,
    body: serde_json::Value,
}

/// Headers prepared by a registered Responses bridge, not by a model caller.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BridgedResponsesHeaders {
    originator: Option<String>,
    user_agent: Option<String>,
    chatgpt_account_id: Option<String>,
}

#[derive(Serialize)]
struct ChatResponseHead {
    status: u16,
    headers: BTreeMap<String, String>,
}

#[derive(Serialize)]
struct ChatResponse {
    #[serde(flatten)]
    head: ChatResponseHead,
    body: String,
}

fn write_head(output: &mut impl Write, head: &ChatResponseHead) -> Result<(), &'static str> {
    serde_json::to_writer(&mut *output, head).map_err(|_| "could not encode response headers")?;
    writeln!(output).map_err(|_| "could not return response headers")?;
    output
        .flush()
        .map_err(|_| "could not return response headers")
}

fn stream_response(
    response: Response,
    head: &ChatResponseHead,
    output: &mut impl Write,
    mode: StreamMode,
) -> Result<(), &'static str> {
    let is_event_stream = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|media_type| media_type.trim().eq_ignore_ascii_case("text/event-stream"));
    if !is_event_stream {
        return Err("upstream did not return an event stream");
    }

    write_head(output, head)?;
    match mode {
        StreamMode::Text => chat_stream::relay(response, output),
        StreamMode::Protocol => chat_stream::relay_protocol(response, output, false),
        StreamMode::Responses => chat_stream::relay_protocol(response, output, true),
    }
}

pub fn chat_completion(
    input: &mut impl Read,
    output: &mut impl Write,
    mode: StreamMode,
) -> Result<(), &'static str> {
    let mut request_body = Vec::new();
    input
        .take(MAX_REQUEST_BYTES + 1)
        .read_to_end(&mut request_body)
        .map_err(|_| "could not read request")?;
    if request_body.len() as u64 > MAX_REQUEST_BYTES {
        return Err("request too large");
    }
    let request: ChatRequest =
        serde_json::from_slice(&request_body).map_err(|_| "invalid request")?;
    send_request(request, output, mode, Duration::from_secs(600))
}

fn send_request(
    request: ChatRequest,
    output: &mut impl Write,
    mode: StreamMode,
    timeout: Duration,
) -> Result<(), &'static str> {
    let url = Url::parse(&request.url).map_err(|_| "invalid upstream URL")?;
    let loopback = url
        .host_str()
        .is_some_and(|host| host == "127.0.0.1" || host == "[::1]");
    if !(url.scheme() == "https" || url.scheme() == "http" && loopback)
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err("upstream must use HTTPS or loopback HTTP");
    }
    if request.bridge_headers.is_some()
        && (mode == StreamMode::Text
            || request.authorization.is_none()
            || url.query().is_some()
            || url.fragment().is_some()
            || !(url.path().ends_with("/responses") || url.path().ends_with("/responses/compact")))
    {
        return Err("invalid bridged Responses request");
    }
    let client = Client::builder()
        .redirect(Policy::none())
        .no_proxy()
        .connect_timeout(Duration::from_secs(10))
        .timeout(timeout)
        .retry(reqwest::retry::never())
        .build()
        .map_err(|_| "could not initialize upstream client")?;
    let stream = request.body["stream"] == true;
    let mut outgoing = client.post(url).json(&request.body);
    if stream {
        outgoing = outgoing.header(reqwest::header::ACCEPT, "text/event-stream");
    }
    if let Some(value) = request.authorization {
        outgoing = outgoing.header(reqwest::header::AUTHORIZATION, value);
    }
    if let Some(headers) = request.bridge_headers {
        for (name, value) in [
            ("originator", headers.originator),
            ("user-agent", headers.user_agent),
            ("chatgpt-account-id", headers.chatgpt_account_id),
        ] {
            if let Some(value) = value {
                outgoing = outgoing.header(name, value);
            }
        }
    }
    let response = outgoing.send().map_err(|_| "upstream request failed")?;
    let status = response.status().as_u16();
    let headers = ["x-request-id", "retry-after", "retry-after-ms"]
        .into_iter()
        .filter_map(|name| {
            response
                .headers()
                .get(name)?
                .to_str()
                .ok()
                .map(|value| (name.to_owned(), value.to_owned()))
        })
        .collect();
    let head = ChatResponseHead { status, headers };
    if stream && response.status().is_success() {
        return stream_response(response, &head, output, mode);
    }
    let body_limit = if mode != StreamMode::Text && response.status().is_success() {
        MAX_STREAM_BYTES
    } else {
        MAX_TEXT_BYTES
    };
    let mut body = Vec::new();
    response
        .take(body_limit + 1)
        .read_to_end(&mut body)
        .map_err(|_| "could not read upstream response")?;
    if body.len() as u64 > body_limit {
        return Err("upstream response too large");
    }
    if stream {
        write_head(output, &head)?;
        return output
            .write_all(&body)
            .map_err(|_| "could not return upstream error");
    }
    let body = String::from_utf8(body).map_err(|_| "upstream response is not UTF-8")?;
    serde_json::to_writer(output, &ChatResponse { head, body })
        .map_err(|_| "could not return upstream response")
}

#[cfg(test)]
mod bridged_responses_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn refuses_bridge_identity_outside_responses() {
        for (url, mode, authorization) in [
            ("https://example.test/chat/completions", StreamMode::Protocol, Some("Bearer synthetic")),
            ("https://example.test/responses?extra=1", StreamMode::Responses, Some("Bearer synthetic")),
            ("https://example.test/responses#fragment", StreamMode::Responses, Some("Bearer synthetic")),
            ("https://example.test/responses", StreamMode::Text, Some("Bearer synthetic")),
            ("https://example.test/responses", StreamMode::Responses, None),
        ] {
            let request = json!({
                "url": url, "authorization": authorization, "body": {"stream": true},
                "bridge_headers": {"chatgpt_account_id": "synthetic-account"},
            }).to_string();
            let mut output = Vec::new();
            assert_eq!(chat_completion(&mut request.as_bytes(), &mut output, mode),
                       Err("invalid bridged Responses request"));
            assert!(output.is_empty());
        }
    }

    #[test]
    fn refuses_headers_outside_the_bridge_contract() {
        let request = br#"{"url":"https://example.test/responses", "body":{},
                           "bridge_headers":{"cookie":"synthetic"}}"#;
        assert_eq!(chat_completion(&mut request.as_slice(), &mut Vec::new(), StreamMode::Responses),
                   Err("invalid request"));
    }
}
