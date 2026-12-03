//! HTTP I/O for URLs and credentials admitted by the backend.

use std::io::{BufRead, Write};
use std::time::Duration;

use crate::{receive, send};
use reqwest::{
    Client, ClientBuilder, Method, Url,
    header::{HeaderMap, HeaderName, HeaderValue},
    redirect::Policy,
};
use serde::{Deserialize, Serialize};

const BODY_LIMIT: usize = 16 * 1024 * 1024;
const HEADER_FRAME_LIMIT: usize = 256 * 1024;

#[derive(Deserialize)]
struct Request {
    method: String,
    url: String,
    headers: Vec<(String, Vec<u8>)>,
    body_length: usize,
    connect_timeout: Option<f64>,
    read_timeout: Option<f64>,
}

#[derive(Serialize)]
struct Head {
    status: u16,
    headers: Vec<(String, Vec<u8>)>,
}

pub fn endpoint(raw: &str) -> Result<Url, &'static str> {
    let url = Url::parse(raw).map_err(|_| "invalid HTTP endpoint")?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err("invalid HTTP endpoint");
    }
    Ok(url)
}

pub fn header_map(values: Vec<(String, Vec<u8>)>) -> Result<HeaderMap, &'static str> {
    let mut headers = HeaderMap::new();
    for (name, value) in values {
        let name = HeaderName::from_bytes(name.as_bytes()).map_err(|_| "invalid HTTP header")?;
        if matches!(
            name.as_str(),
            "connection"
                | "keep-alive"
                | "proxy-connection"
                | "proxy-authorization"
                | "te"
                | "trailer"
                | "transfer-encoding"
                | "upgrade"
        ) {
            continue;
        }
        let value = HeaderValue::from_bytes(&value).map_err(|_| "invalid HTTP header")?;
        headers.append(name, value);
    }
    Ok(headers)
}

fn deadline(value: Option<f64>) -> Result<Option<Duration>, &'static str> {
    value
        .map(|seconds| Duration::try_from_secs_f64(seconds).map_err(|_| "invalid HTTP deadline"))
        .transpose()
}

pub fn client_builder() -> ClientBuilder {
    Client::builder()
        .redirect(Policy::none())
        .retry(reqwest::retry::never())
        .no_proxy()
}

async fn relay(
    request: Request,
    body: Vec<u8>,
    output: &mut impl Write,
) -> Result<(), &'static str> {
    let method = match request.method.as_str() {
        "GET" => Method::GET,
        "POST" => Method::POST,
        "DELETE" => Method::DELETE,
        _ => return Err("unsupported HTTP method"),
    };
    let url = endpoint(&request.url)?;
    let mut builder = client_builder();
    if let Some(timeout) = deadline(request.connect_timeout)? {
        builder = builder.connect_timeout(timeout);
    }
    if let Some(timeout) = deadline(request.read_timeout)? {
        builder = builder.read_timeout(timeout);
    }
    let client = builder
        .build()
        .map_err(|_| "could not initialize HTTP client")?;
    let mut outgoing = client
        .request(method, url)
        .headers(header_map(request.headers)?);
    if !body.is_empty() {
        outgoing = outgoing.body(body);
    }
    let mut response = match outgoing.send().await {
        Ok(response) => response,
        Err(error) => {
            let reason = match (error.is_timeout(), error.is_connect()) {
                (true, true) => "connect-timeout",
                (true, false) => "read-timeout",
                (false, true) => "connect-error",
                (false, false) => "read-error",
            };
            return send(output, serde_json::json!({"error":reason}));
        }
    };
    if response
        .content_length()
        .is_some_and(|size| size > BODY_LIMIT as u64)
    {
        return Err("HTTP response too large");
    }
    let head = Head {
        status: response.status().as_u16(),
        headers: response
            .headers()
            .iter()
            .map(|(name, value)| (name.to_string(), value.as_bytes().to_vec()))
            .collect(),
    };
    let encoded =
        serde_json::to_vec(&head).map_err(|_| "could not encode HTTP response headers")?;
    if encoded.len() >= HEADER_FRAME_LIMIT {
        return Err("HTTP response headers too large");
    }
    output
        .write_all(&encoded)
        .and_then(|()| output.write_all(b"\n"))
        .and_then(|()| output.flush())
        .map_err(|_| "could not return HTTP response headers")?;
    let mut remaining = BODY_LIMIT;
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "HTTP response interrupted")?
    {
        remaining = remaining
            .checked_sub(chunk.len())
            .ok_or("HTTP response too large")?;
        output
            .write_all(&chunk)
            .and_then(|()| output.flush())
            .map_err(|_| "could not return HTTP response body")?;
    }
    Ok(())
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), &'static str> {
    let request: Request =
        serde_json::from_value(receive(input)?).map_err(|_| "invalid HTTP request")?;
    if request.body_length > BODY_LIMIT {
        return Err("HTTP request too large");
    }
    let mut body = vec![0; request.body_length];
    input
        .read_exact(&mut body)
        .map_err(|_| "incomplete HTTP request body")?;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "could not initialize HTTP runtime")?
        .block_on(relay(request, body, output))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_session_metadata_and_duplicate_values() {
        let headers = header_map(vec![
            ("mcp-session-id".into(), b"test-session".to_vec()),
            ("x-example".into(), b"first".to_vec()),
            ("x-example".into(), b"second".to_vec()),
            ("connection".into(), b"keep-alive".to_vec()),
        ])
        .unwrap();
        assert_eq!(headers["mcp-session-id"], "test-session");
        assert_eq!(
            headers.get_all("x-example").iter().collect::<Vec<_>>(),
            ["first", "second"]
        );
        assert!(!headers.contains_key("connection"));
        assert!(endpoint("http://user:password@example.test/mcp").is_err());
        assert!(endpoint("file:///etc/hosts").is_err());
    }
}
