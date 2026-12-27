//! One short-lived authenticated session for a list/readmission/call cycle.
//! Never forward server-internal metadata, follow redirects or retry a call.
use super::*;
use reqwest::{Client, StatusCode};

mod events;
pub(in crate::app::services) mod preview;
const VERSION: &str = "2025-11-25";

pub(super) struct Session {
    client: Client,
    headers: HeaderMap,
    url: reqwest::Url,
    events: Option<events::Events>,
    pool: sqlx::PgPool,
    grant: Option<crate::app::connection::mcp_oauth::Lease>,
    failure: &'static str,
    last_id: u64,
    discovery_timeout: Option<std::time::Duration>,
}

impl Session {
    pub(super) async fn exchange(
        &mut self,
        method: &str,
        id: Option<u64>,
        params: Value,
    ) -> Option<Value> {
        // A session can carry a long tool call after discovery, including
        // on the same legacy SSE stream. Time only the setup and each page.
        if (matches!(method, "initialize" | "notifications/initialized") || method.ends_with("/list"))
            && let Some(duration) = self.discovery_timeout
        {
            return match tokio::time::timeout(duration, self.rpc(method, id, params)).await {
                Ok(result) => result,
                Err(_) => {
                    self.failure = "timeout";
                    None
                }
            };
        }
        self.rpc(method, id, params).await
    }

    async fn rpc(
        &mut self,
        method: &str,
        id: Option<u64>,
        params: Value,
    ) -> Option<Value> {
        self.failure = "protocol";
        // Each page and each subsequent invocation needs a fresh JSON-RPC ID.
        let id = match id {
            Some(preferred) => {
                self.last_id = preferred.max(self.last_id.checked_add(1)?);
                Some(self.last_id)
            }
            None => None,
        };
        let mut message = json!({"jsonrpc":"2.0","method":method,"params":params});
        if let Some(id) = id {
            message["id"] = json!(id)
        }
        if let Some(grant) = &self.grant
            && !grant.valid(&self.pool).await
        {
            return None;
        }
        let mut response = self
            .client
            .post(self.url.clone())
            .headers(self.headers.clone())
            .header("Accept", "application/json, text/event-stream")
            .header("Content-Type", "application/json")
            .body(message.to_string())
            .send()
            .await
            .map_err(|error| {
                self.failure = if error.is_timeout() { "timeout" } else { "tcp" };
            })
            .ok()?;
        self.failure = preview::failure_kind(response.status());
        if response
            .headers()
            .get("content-encoding")
            .is_some_and(|v| !v.as_bytes().eq_ignore_ascii_case(b"identity"))
        {
            return None;
        }
        if response.status() == StatusCode::UNAUTHORIZED
            && let Some(grant) = &self.grant
        {
            grant.invalidate(&self.pool).await;
            return None;
        }
        let Some(id) = id else {
            return (response.status() == StatusCode::ACCEPTED).then_some(Value::Null);
        };
        if let Some(stream) = &mut self.events {
            if response.status() != StatusCode::ACCEPTED {
                return None;
            }
            return stream.receive(id).await;
        }
        if response.status() != StatusCode::OK {
            return None;
        }
        if method == "initialize" {
            if let Some(session) = response.headers().get("mcp-session-id") {
                let mut session = session.clone();
                session.set_sensitive(true);
                self.headers.insert("mcp-session-id", session);
            }
        }
        let kind = response
            .headers()
            .get("content-type")?
            .to_str()
            .ok()?
            .split(';')
            .next()?
            .trim()
            .to_ascii_lowercase();
        let mut bytes = Vec::new();
        let mut start = 0;
        while let Some(chunk) = response.chunk().await.ok()? {
            bytes.try_reserve(chunk.len()).ok()?;
            let offset = bytes.len();
            bytes.extend_from_slice(&chunk);
            if kind == "text/event-stream" {
                for i in offset..bytes.len() {
                    if bytes[i] == b'\n'
                        && (bytes[start..=i].ends_with(b"\n\n")
                            || bytes[start..=i].ends_with(b"\r\n\r\n"))
                    {
                        if let Some(frame) = stream_response(&bytes[start..=i], id) {
                            return Some(frame);
                        }
                        start = i + 1;
                    }
                }
                // Drop consumed notifications while waiting for the reply.
                if start > 0 {
                    bytes.drain(..start);
                    start = 0;
                }
            }
        }
        if kind != "application/json" {
            return None;
        }
        result(serde_json::from_slice(&bytes).ok()?, id)
    }

    async fn connect(
        pool: &sqlx::PgPool,
        account: &Inventory,
        category: &str,
    ) -> Option<(Self, Value)> {
        Self::connect_with(pool, account, category, json!({})).await
    }

    pub(super) async fn connect_with(
        pool: &sqlx::PgPool,
        account: &Inventory,
        category: &str,
        capabilities: Value,
    ) -> Option<(Self, Value)> {
        let client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .build()
            .ok()?;
        let (events, url) = if account.legacy_sse {
            let (events, target) = crate::core::settings::remote_control(
                8, events::Events::open(pool, &client, account),
            ).await.ok()??;
            (Some(events), target)
        } else {
            (None, account.url.clone())
        };
        let mut session = Self {
            pool: pool.clone(),
            grant: account.grant.clone(),
            client,
            url,
            events,
            headers: account.headers.clone(),
            failure: "protocol",
            last_id: 0,
            discovery_timeout: crate::core::settings::remote_control_timeout(8),
        };
        let init=session.exchange("initialize",Some(1),json!({"protocolVersion":VERSION,"capabilities":capabilities,"clientInfo":{"name":"Galaris","version":env!("CARGO_PKG_VERSION")}})).await?;
        let version = init["protocolVersion"].as_str()?;
        if !matches!(
            version,
            VERSION | "2025-06-18" | "2025-03-26" | "2024-11-05"
        ) || !init["capabilities"][category].is_object()
        {
            return None;
        }
        session
            .headers
            .insert("mcp-protocol-version", HeaderValue::from_str(version).ok()?);
        session
            .exchange("notifications/initialized", None, json!({}))
            .await?;
        Some((session, init))
    }

    pub(super) async fn discover(
        pool: &sqlx::PgPool,
        account: &Account,
        templates: bool,
        requested: Option<&str>,
    ) -> Option<(Self, Vec<Value>)> {
        let category = protocol::category(account.kind);
        let target = Inventory {
            protected: Vec::new(),
            legacy_sse: account.legacy_sse,
            grant: account.grant.clone(),
            url: account.url.clone(),
            headers: account.headers.clone(),
        };
        let (mut session, _) = Self::connect(pool, &target, category).await?;
        let incoming = session.pages(category, templates).await?;
        if account.kind == Kind::Resource
            && let Some(uri) = requested
        {
            let local = account.local(uri)?;
            if local.contains(['{', '}']) {
                return None;
            }
            // A declared concrete resource takes precedence. Refusal or an
            // invalid definition must never fall back to a template.
            if !incoming.iter().any(|entry| entry["uri"] == local) {
                let templates = session.pages(category, true).await?;
                let mut candidates = templates.iter().filter(|entry| {
                    entry["uriTemplate"]
                        .as_str()
                        .is_some_and(|pattern| protocol::matches(pattern, &local))
                });
                let mut choice = account.definition(candidates.next()?, true)?;
                if candidates.next().is_some() {
                    return None;
                }
                choice["uri"] = json!(uri);
                return Some((session, vec![choice]));
            }
        }
        let tools = incoming
            .iter()
            .filter_map(|item| account.definition(item, templates))
            .collect();
        Some((session, tools))
    }
    pub(super) async fn pages(&mut self, category: &str, templates: bool) -> Option<Vec<Value>> {
        let (method, key, start) = if templates {
            (
                "resources/templates/list".to_owned(),
                "resourceTemplates",
                11,
            )
        } else {
            (format!("{category}/list"), category, 2)
        };
        let mut incoming = vec![];
        let mut params = json!({});
        let mut seen = std::collections::BTreeSet::new();
        loop {
            let mut page = self.exchange(&method, Some(start), params).await?;
            incoming.append(page[key].as_array_mut()?);
            if page["nextCursor"].is_null() || page["nextCursor"] == "" {
                break;
            }
            let cursor = page["nextCursor"].as_str()?;
            if !seen.insert(cursor.to_owned()) {
                break;
            }
            params = json!({"cursor":cursor});
        }
        Some(incoming)
    }

    pub(super) async fn invoke(
        &mut self,
        account: &Account,
        name: &str,
        args: &Value,
        desktop_owner: Option<&str>,
    ) -> Option<Value> {
        match account.kind {
            Kind::Prompt => {
                return protocol::prompt(
                    &self
                        .exchange(
                            "prompts/get",
                            Some(10),
                            json!({"name":name,"arguments":args}),
                        )
                        .await?,
                );
            }
            Kind::Resource => {
                return protocol::resource(
                    &self
                        .exchange("resources/read", Some(10), json!({"uri":name}))
                        .await?,
                    account,
                    name,
                );
            }
            Kind::Tool => (),
        }
        let mut params = json!({"name":name,"arguments":args});
        if let Some(owner) = desktop_owner {
            params["_meta"] = json!({"galaris.desktop/v1":owner});
        }
        let result = self.exchange("tools/call", Some(10), params).await?;
        let is_error = result.get("isError").map_or(Some(false), Value::as_bool)?;
        if desktop_owner.is_some() && name == "screenshot" && !is_error {
            let session = args["session_id"].as_str()?.to_owned();
            let frame = tokio::task::spawn_blocking(move || desktop_frame(&result, &session))
                .await
                .ok()?;
            return Some(frame.unwrap_or_else(|| {
                json!({"isError":true,"content":[{"type":"text","text":"Invalid desktop screenshot. No image available."}]})
            }));
        }
        let content = result["content"].as_array();
        let blocks: Vec<_> = content
            .into_iter()
            .flatten()
            .filter_map(protocol::content)
            .collect();
        if blocks.is_empty()
            && !result["structuredContent"].is_object()
            && content.is_none_or(|items| !items.is_empty())
        {
            return None;
        }
        let mut data = json!({"isError":is_error,"content":blocks});
        if result["structuredContent"].is_object() {
            data["structuredContent"] = result["structuredContent"].clone();
        }
        Some(data)
    }
}

fn desktop_frame(result: &Value, session: &str) -> Option<Value> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use image::{ImageFormat, ImageReader};
    let [metadata, image] = result["content"].as_array()?.as_slice() else {
        return None;
    };
    if metadata["type"] != "text"
        || image["type"] != "image"
        || image["mimeType"] != "image/jpeg"
    {
        return None;
    }
    let text = metadata["text"].as_str()?;
    let info: Value = serde_json::from_str(text).ok()?;
    let data = image["data"].as_str()?;
    // Both the original Desktop client and the resizable stream report JPEG dimensions.
    // Only the latter also reports the dimensions of the source before downscaling.
    if info["session_id"] != session
        || info["geometry_generation"].as_u64()? == 0
        || info["frame"].as_u64()? == 0
        || info.get("refreshed").is_some_and(|value| !value.is_boolean())
    {
        return None;
    }
    let bytes = STANDARD.decode(data).ok()?;
    let reader = || ImageReader::with_format(std::io::Cursor::new(&bytes), ImageFormat::Jpeg);
    let (width, height) = reader().into_dimensions().ok()?;
    match (info.get("source_width"), info.get("source_height")) {
        (None, None) => (),
        (Some(w), Some(h))
            if w.as_u64()? >= u64::from(width) && h.as_u64()? >= u64::from(height) => (),
        _ => return None,
    }
    if width == 0
        || height == 0
        || info["width"] != width
        || info["height"] != height
        || !bytes.ends_with(&[0xff, 0xd9])
    {
        return None;
    }
    reader().decode().ok()?;
    Some(json!({"isError":false,"content":[
        {"type":"text","text":text},
        {"type":"image","mimeType":"image/jpeg","data":data}
    ]}))
}

#[test]
fn desktop_frames_require_a_complete_jpeg_matching_the_active_session() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let session = Uuid::new_v4().to_string();
    for width in [12, 1601] {
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(width, 10)
            .write_to(&mut bytes, image::ImageFormat::Jpeg)
            .unwrap();
        let data = STANDARD.encode(bytes.get_ref());
        let mut info = json!({"session_id":session,"width":width,"height":10,
            "geometry_generation":2,"frame":3,"uri":null});
        let mut reply = json!({"isError":false,"content":[
            {"type":"text","text":info.to_string()},
            {"type":"image","mimeType":"image/jpeg","data":data}
        ]});
        assert_eq!(desktop_frame(&reply, &session).as_ref(), Some(&reply));
        assert!(desktop_frame(&reply, "another-session").is_none());
        info["source_width"] = json!(width);
        info["source_height"] = json!(10);
        info["refreshed"] = json!(false);
        reply["content"][0]["text"] = json!(info.to_string());
        assert_eq!(desktop_frame(&reply, &session).as_ref(), Some(&reply));
        for (field, invalid) in [
            ("width", 13),
            ("height", 9),
            ("geometry_generation", 0),
            ("source_width", 11),
            ("refreshed", 1),
        ] {
            let saved = info[field].take();
            info[field] = json!(invalid);
            reply["content"][0]["text"] = json!(info.to_string());
            assert!(desktop_frame(&reply, &session).is_none());
            info[field] = saved;
        }
        reply["content"][0]["text"] = json!(info.to_string());
        let original = bytes.into_inner();
        let mut large = original[..2].to_vec();
        // JPEG permits multiple comment segments before the image.
        for _ in 0..6 {
            large.extend_from_slice(&[0xff, 0xfe, 0xff, 0xff]);
            large.resize(large.len() + 65533, b'x');
        }
        large.extend_from_slice(&original[2..]);
        reply["content"][1]["data"] = json!(STANDARD.encode(&large));
        assert!(desktop_frame(&reply, &session).is_some());
        let truncated = original[..original.len() - 2].to_vec();
        for invalid in [vec![0xff, 0xd8, 0xff], truncated] {
            reply["content"][1]["data"] = json!(STANDARD.encode(invalid));
            assert!(desktop_frame(&reply, &session).is_none());
        }
        reply["content"].as_array_mut().unwrap().pop();
        assert!(desktop_frame(&reply, &session).is_none());
    }
}

#[tokio::test]
async fn silent_discovery_times_out_but_a_slow_tool_can_finish() {
    use axum::{Json, Router, routing::post};
    use std::time::Duration;
    crate::core::tls::install_default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/rpc", listener.local_addr().unwrap());
    let router = Router::new().route("/rpc", post(|Json(call): Json<Value>| async move {
        tokio::time::sleep(Duration::from_millis(200)).await;
        Json(json!({"jsonrpc":"2.0","id":call["id"],"result":{"ok":true}}))
    }));
    let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let mut session = Session {
        client: Client::builder().no_proxy().build().unwrap(),
        url: url.parse().unwrap(),
        headers: HeaderMap::new(),
        events: None,
        pool: sqlx::PgPool::connect_lazy("postgres://unused:unused@localhost/unused").unwrap(),
        grant: None,
        failure: "protocol",
        last_id: 0,
        discovery_timeout: Some(Duration::from_millis(50)),
    };
    assert!(session.exchange("tools/list", Some(1), json!({})).await.is_none());
    assert_eq!(session.failure, "timeout");
    let reply = session.exchange("tools/call", Some(2), json!({})).await;
    assert_eq!(reply, Some(json!({"ok":true})));
    session.discovery_timeout = None;
    assert!(session.exchange("tools/list", Some(3), json!({})).await.is_some());
    task.abort();
}

fn result(mut frame: Value, id: u64) -> Option<Value> {
    (frame["jsonrpc"] == "2.0"
        && frame["id"] == id
        && frame["result"].is_object()
        && frame.get("error").is_none())
    .then(|| frame["result"].take())
}

fn stream_response(bytes: &[u8], id: u64) -> Option<Value> {
    let text = std::str::from_utf8(bytes).ok()?.replace("\r\n", "\n");
    let (complete, _) = text.rsplit_once("\n\n")?;
    complete.split("\n\n").find_map(|event| {
        let data = event
            .lines()
            .filter_map(|line| line.strip_prefix("data:"))
            .collect::<Vec<_>>()
            .join("\n");
        result(serde_json::from_str(&data).ok()?, id)
    })
}

pub(super) fn safe_schema(value: &Value) -> bool {
    match value {
        Value::Array(values) => values.iter().all(safe_schema),
        Value::Object(object) => object.iter().all(|(key, value)| {
            match key.as_str() {
                "$ref" | "$recursiveRef" | "$dynamicRef" => value.as_str().is_some_and(|s| s.starts_with('#')),
                _ => safe_schema(value),
            }
        }),
        _ => true,
    }
}

impl Inventory {
    /// Remote labels and descriptions are untrusted even after authentication.
    pub(crate) async fn public_list(
        &self,
        pool: &sqlx::PgPool,
        all: bool,
    ) -> Option<Vec<(Kind, String, String)>> {
        let mut rows = self.list(pool, all).await?;
        rows.retain(|(_, name, description)| {
            self.safe_metadata(name) && self.safe_metadata(description)
        });
        Some(rows)
    }

    /// Include disabled capabilities so a manager can restore their policy.
    pub(crate) async fn list(
        &self,
        pool: &sqlx::PgPool,
        all: bool,
    ) -> Option<Vec<(Kind, String, String)>> {
        let (mut session, init) = Session::connect(pool, self, "tools").await?;
        let mut rows = Vec::new();
        for (kind, template) in [
            (Kind::Tool, false),
            (Kind::Resource, false),
            (Kind::Resource, true),
            (Kind::Prompt, false),
        ] {
            let category = protocol::category(kind);
            if (!all && kind != Kind::Tool) || !init["capabilities"][category].is_object() {
                continue;
            }
            let field = if template {
                "uriTemplate"
            } else {
                protocol::field(kind)
            };
            for item in session.pages(category, template).await? {
                let Some(name) = item[field].as_str() else {
                    continue;
                };
                if name.is_empty() || name.contains('\0') {
                    continue;
                }
                rows.push((
                    kind,
                    name.to_owned(),
                    item["description"].as_str().unwrap_or("").to_owned(),
                ));
            }
        }
        Some(rows)
    }
}
