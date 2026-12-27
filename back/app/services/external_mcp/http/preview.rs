//! Diagnostics use the same HTTP and SSE framing as normal calls, with a
//! pinned address, a limited discovery budget and no invocation operation.
use super::*;
use crate::app::services::{definition_update, management_read};
use std::net::SocketAddr;

pub(in crate::app::services) struct Target {
    pub(in crate::app::services) url: reqwest::Url,
    headers: HeaderMap,
    protected: Vec<String>,
    legacy: bool,
}

type Params = BTreeMap<String, Option<String>>;

fn parameter(params: &Params, name: &str) -> Option<String> {
    params.get(name)?.as_ref().filter(|v| !v.is_empty()).cloned()
}

fn checked_config(
    config: &Value,
    saved: &Value,
    params: &Params,
    key: Option<&Encryption>,
) -> Option<Value> {
    let mut config = config::mcp(config).ok()?;
    if params.len() > 100 || config["headers"].as_object()?.len() > 100
        || config["auth"]["type"] == "oauth"
    {
        return None;
    }
    // A masked credential belongs to the saved endpoint. A caller cannot
    // submit arbitrary Fernet ciphertext for decryption at a different URL.
    for field in ["headers", "env"] {
        if config[field]
            .as_object()?
            .values()
            .any(|v| v.as_str().is_some_and(management_read::sealed_value))
        {
            return None;
        }
    }
    if config["auth"]["token_static"]
        .as_str()
        .is_some_and(management_read::sealed_value)
    {
        return None;
    }
    let empty = Value::Null;
    let stdio = config["type"] == "stdio";
    let same_transport = if stdio {
        saved["type"] == "stdio"
            && saved["command"] == config["command"]
            && saved["args"] == config["args"]
    } else {
        saved["type"] != "stdio"
    };
    let previous = if same_transport && saved["url"] == config["url"] {
        saved
    } else {
        &empty
    };
    definition_update::protect_mcp(&mut config, previous, key).ok()?;
    // Validate references before any probe. Environment values never become
    // request headers or part of the diagnostic report.
    for field in ["env", "headers"] {
        // HTTP headers are resolved by build_credentials below.
        if field == "headers" && !stdio {
            continue;
        }
        for value in config[field].as_object()?.values() {
            let literal = value.as_str()?;
            let resolved = if management_read::sealed_value(literal) {
                runtime_secret(literal, key?)?
            } else {
                literal.to_owned()
            };
            expand(&resolved, |name| parameter(params, name))?;
        }
    }
    Some(config)
}

/// Validate a local transport without constructing an executable target.
pub(in crate::app::services) fn check_stdio(
    config: &Value,
    saved: &Value,
    params: &Params,
    key: Option<&Encryption>,
) -> Option<()> {
    let config = checked_config(config, saved, params, key)?;
    if config["type"] != "stdio" || config["command"].as_str()?.trim().is_empty() {
        return None;
    }
    let field = |name: &str| parameter(params, name);
    expand(config["url"].as_str().unwrap_or_default(), field)?;
    let auth = &config["auth"];
    match auth["type"].as_str()? {
        "none" => (),
        "basic" => {
            field(auth["login_param"].as_str()?)?;
            field(auth["password_param"].as_str()?)?;
        }
        "bearer" | "header" => {
            auth["param"].as_str().and_then(field).or_else(|| {
                runtime_secret(auth["token_static"].as_str()?, key?).filter(|v| !v.is_empty())
            })?;
        }
        _ => return None,
    }
    Some(())
}

pub(in crate::app::services) fn prepare(
    config: &Value,
    saved: &Value,
    params: &Params,
    key: &Encryption,
) -> Option<Target> {
    if !matches!(config["type"].as_str()?, "http" | "sse") {
        return None;
    }
    let config = checked_config(config, saved, params, Some(key))?;
    let mut protected = Vec::new();
    let field = |name: &str| parameter(params, name);
    let (url, mut headers, _) = build_credentials(&config, key, field)?;
    if let Some(token) = config["auth"]["token_static"].as_str() {
        protected.push(runtime_secret(token, key)?);
    }
    for value in params.values().flatten() {
        if !value.is_empty() {
            protected.push(value.clone());
        }
    }
    for value in headers.values() {
        let text = value.to_str().ok()?;
        protected.push(text.into());
        if let Some((_, secret)) = text.split_once(' ') {
            protected.push(secret.into());
        }
    }
    protected.retain(|v| !v.is_empty());
    protected.sort_by_key(|v| std::cmp::Reverse(v.len()));
    protected.dedup();
    headers.insert("accept-encoding", HeaderValue::from_static("identity"));
    Some(Target {
        url,
        headers,
        protected,
        legacy: config["type"] == "sse",
    })
}

pub(super) fn failure_kind(status: StatusCode) -> &'static str {
    match status.as_u16() {
        401 => "authentication",
        403 => "authorization",
        404 => "endpoint",
        500..=599 => "server",
        _ => "protocol",
    }
}

impl Target {
    async fn connect(
        &self,
        pool: &sqlx::PgPool,
        address: SocketAddr,
    ) -> Result<Session, &'static str> {
        let client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .resolve(self.url.host_str().ok_or("configuration")?, address)
            .build()
            .map_err(|_| "configuration")?;
        let (events, url) = if self.legacy {
            let response = client
                .get(self.url.clone())
                .headers(self.headers.clone())
                .header("Accept", "text/event-stream")
                .send()
                .await
                .map_err(|e| if e.is_timeout() { "timeout" } else { "tcp" })?;
            let failure = failure_kind(response.status());
            let (events, target) = events::Events::open_response(response, &self.url)
                .await
                .ok_or(failure)?;
            (Some(events), target)
        } else {
            (None, self.url.clone())
        };
        Ok(Session {
            client,
            url,
            events,
            headers: self.headers.clone(),
            pool: pool.clone(),
            grant: None,
            failure: "protocol",
            response_limit: 2 * 1024 * 1024,
            discovery_timeout: crate::core::settings::remote_control_timeout(30),
        })
    }

    pub(in crate::app::services) async fn discover(
        &self,
        pool: &sqlx::PgPool,
        address: SocketAddr,
    ) -> Result<(Vec<Value>, bool), &'static str> {
        let mut session = crate::core::settings::remote_control(30, self.connect(pool, address))
            .await
            .map_err(|_| "timeout")??;
        let result = discover(&mut session, &self.protected)
            .await
            .ok_or(session.failure);
        if session.events.is_none() && session.headers.contains_key("mcp-session-id") {
            // A failed close never retries or invalidates a successful read.
            tokio::spawn(async move {
                let close = session
                    .client
                    .delete(session.url)
                    .headers(session.headers);
                let _ = crate::core::http::control_request(close, 2).send().await;
            });
        }
        result
    }
}

async fn discover(session: &mut Session, secrets: &[String]) -> Option<(Vec<Value>, bool)> {
    let init=session.exchange("initialize",Some(1),json!({"protocolVersion":VERSION,"capabilities":{},"clientInfo":{"name":"Galaris","version":env!("CARGO_PKG_VERSION")}})).await?;
    let version = init["protocolVersion"].as_str()?;
    if !matches!(
        version,
        VERSION | "2025-06-18" | "2025-03-26" | "2024-11-05"
    ) || !init["capabilities"].is_object()
    {
        return None;
    }
    session
        .headers
        .insert("mcp-protocol-version", HeaderValue::from_str(version).ok()?);
    session
        .exchange("notifications/initialized", None, json!({}))
        .await?;
    let mut tools = Vec::new();
    let mut params = json!({});
    let mut seen = std::collections::BTreeSet::new();
    let mut size = 0;
    for id in 2..12 {
        let page = session.exchange("tools/list", Some(id), params).await?;
        for tool in page["tools"].as_array()? {
            size += tool.to_string().len();
            if tools.len() >= 500 || size > 1024 * 1024 {
                return Some((tools, true));
            }
            tools.push(project(tool, secrets)?);
        }
        if page["nextCursor"].is_null() || page["nextCursor"] == "" {
            return Some((tools, false));
        }
        let cursor = page["nextCursor"].as_str()?;
        if !seen.insert(cursor.to_owned()) {
            break;
        }
        params = json!({"cursor":cursor});
    }
    Some((tools, true))
}

fn project(tool: &Value, secrets: &[String]) -> Option<Value> {
    let name = tool["name"].as_str()?;
    let description = tool["description"].as_str().unwrap_or("");
    let mut result = json!({"input_schema":tool["inputSchema"],"output_schema":tool["outputSchema"],"annotations":tool["annotations"]});
    let oversized = result.to_string().len() > 65536;
    for key in ["input_schema", "output_schema", "annotations"] {
        if oversized || !result[key].is_object() {
            result[key] = Value::Null;
        }
    }
    result["name"] = json!(name.chars().take(255).collect::<String>());
    result["description"] = json!(description.chars().take(8192).collect::<String>());
    result["truncated"] = json!(oversized || description.chars().count() > 8192);
    // Schema property names and descriptions can both echo credentials.
    for field in result.as_object_mut()?.values_mut() {
        scrub(field, secrets);
    }
    Some(result)
}

fn scrub(value: &mut Value, secrets: &[String]) {
    let redact = |text: &mut String| {
        if secrets.iter().any(|v| text.contains(v)) {
            *text = "[redacted]".to_owned();
        }
    };
    match value {
        Value::Array(values) => values.iter_mut().for_each(|v| scrub(v, secrets)),
        Value::Object(values) => {
            for (mut name, mut field) in std::mem::take(values) {
                redact(&mut name);
                scrub(&mut field, secrets);
                values.insert(name, field);
            }
        }
        Value::String(s) => redact(s),
        _ => (),
    }
}
