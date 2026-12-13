//! Legacy MCP over SSE. A POST target returned by a remote event may
//! change the path or query, never the trusted origin or credentials.
use super::*;

pub(super) struct Events {
    response: reqwest::Response,
    buffer: Vec<u8>,
}

impl Events {
    pub(super) async fn open(
        pool: &sqlx::PgPool,
        client: &Client,
        account: &Inventory,
    ) -> Option<(Self, reqwest::Url)> {
        if let Some(grant) = &account.grant
            && !grant.valid(pool).await
        {
            return None;
        }
        let response = client
            .get(account.url.clone())
            .headers(account.headers.clone())
            .header("Accept", "text/event-stream")
            .send()
            .await
            .ok()?;
        if response.status() == StatusCode::UNAUTHORIZED
            && let Some(grant) = &account.grant
        {
            grant.invalidate(pool).await;
            return None;
        }
        Self::open_response(response, &account.url).await
    }

    pub(super) async fn open_response(
        response: reqwest::Response,
        base: &reqwest::Url,
    ) -> Option<(Self, reqwest::Url)> {
        if response.status() != StatusCode::OK
            || response
                .headers()
                .get("content-encoding")
                .is_some_and(|v| !v.as_bytes().eq_ignore_ascii_case(b"identity"))
            || !response
                .headers()
                .get("content-type")?
                .to_str()
                .ok()?
                .split(';')
                .next()?
                .trim()
                .eq_ignore_ascii_case("text/event-stream")
        {
            return None;
        }
        let mut events = Self {
            response,
            buffer: vec![],
        };
        let (kind, target) = events.next().await?;
        if kind != "endpoint" {
            return None;
        }
        let url = same_origin(base, &target)?;
        Some((events, url))
    }

    async fn next(&mut self) -> Option<(String, String)> {
        let mut offset = 0;
        let mut count = 0;
        loop {
            let end = (offset..self.buffer.len()).find(|&i| {
                self.buffer[i] == b'\n'
                    && (self.buffer[..=i].ends_with(b"\n\n")
                        || self.buffer[..=i].ends_with(b"\r\n\r\n"))
            });
            if let Some(end) = end {
                let bytes = self.buffer.drain(..=end).collect::<Vec<_>>();
                count += bytes.len();
                if count > MAX_RESPONSE {
                    return None;
                }
                offset = 0;
                let mut kind = "message";
                let mut data = vec![];
                for line in std::str::from_utf8(&bytes).ok()?.lines() {
                    if let Some(value) = line.strip_prefix("event:") {
                        kind = value.trim()
                    }
                    if let Some(value) = line.strip_prefix("data:") {
                        data.push(value.trim_start())
                    }
                }
                if !data.is_empty() {
                    return Some((kind.to_owned(), data.join("\n")));
                }
            } else {
                offset = self.buffer.len();
                let chunk = self.response.chunk().await.ok()??;
                if count + offset + chunk.len() > MAX_RESPONSE {
                    return None;
                }
                self.buffer.extend_from_slice(&chunk);
            }
        }
    }

    pub(super) async fn receive(&mut self, id: u8) -> Option<Value> {
        for _ in 0..32 {
            let (kind, data) = self.next().await?;
            if kind != "message" {
                return None;
            }
            let frame: Value = serde_json::from_str(&data).ok()?;
            if frame.get("id").is_none()
                && frame["method"]
                    .as_str()
                    .is_some_and(|s| s.starts_with("notifications/"))
            {
                continue;
            }
            return result(frame, id);
        }
        None
    }
}

fn same_origin(base: &reqwest::Url, target: &str) -> Option<reqwest::Url> {
    if target.is_empty() || target.len() > 8192 {
        return None;
    }
    let url = base.join(target).ok()?;
    (url.origin() == base.origin()
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none())
    .then_some(url)
}

#[test]
fn legacy_endpoint_cannot_redirect_service_credentials() {
    let base = reqwest::Url::parse("https://mcp.invalid/sse").unwrap();
    assert_eq!(
        same_origin(&base, "/rpc?id=1").unwrap().as_str(),
        "https://mcp.invalid/rpc?id=1"
    );
    for path in [
        "https://other.invalid/rpc",
        "//other.invalid",
        "http://mcp.invalid/rpc",
        "https://mcp.invalid:444/rpc",
        "https://someone@mcp.invalid",
    ] {
        assert!(same_origin(&base, path).is_none());
    }
}
