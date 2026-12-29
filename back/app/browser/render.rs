//! Rendering transport for authorized local content and owner-scoped captures.
use crate::core::http::ApiError;
use crate::core::params;
use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};
use std::{collections::BTreeMap, time::Duration};

const EXECUTOR_TIMEOUT: &str = "BROWSER_EXECUTOR_TIMEOUT_SECONDS";
const SETTINGS: &[&str] = &[
    EXECUTOR_TIMEOUT,
    "BROWSER_SESSION_TTL_SECONDS",
    "BROWSER_MAX_SESSIONS",
    "BROWSER_CONTENT_MAX_CHARS",
    "BROWSER_HTML_MAX_BYTES",
    "BROWSER_SCREENSHOT_TILE_HEIGHT",
    "BROWSER_SCREENSHOT_MAX_TILES",
    "BROWSER_SCREENSHOT_MAX_TOTAL_BYTES",
    "BROWSER_VIEWPORT_WIDTH",
    "BROWSER_VIEWPORT_HEIGHT",
];

pub(crate) async fn settings(pool: &PgPool) -> Result<Value, ApiError> {
    snapshot(params::stored_values(pool, SETTINGS).await?)
}

// Admission and its approval signature must see this transaction's settings.
pub(super) async fn settings_in(db: &mut PgConnection) -> Result<Value, ApiError> {
    snapshot(params::stored_values_in(db, SETTINGS).await?)
}

fn snapshot(values: BTreeMap<String, Option<String>>) -> Result<Value, ApiError> {
    let mut settings = json!({});
    for &name in SETTINGS {
        let key = name.trim_start_matches("BROWSER_").to_ascii_lowercase();
        let stored = values.get(name).and_then(Option::as_deref);
        let value =
            params::normalized_runtime_value(name, stored).ok_or_else(ApiError::internal)?;
        settings[key] = if name == EXECUTOR_TIMEOUT {
            json!(value.parse::<f64>().map_err(|_| ApiError::internal())?)
        } else {
            json!(value.parse::<u64>().map_err(|_| ApiError::internal())?)
        };
    }
    Ok(settings)
}

// Transport preferences are not part of an approved page observation.
// Offline PDF, SVG and 3D rendering do not carry browser session settings.
pub(super) fn take_executor_timeout(settings: &mut Value) -> Option<Duration> {
    let seconds = settings
        .as_object_mut()?
        .remove("executor_timeout_seconds")?
        .as_f64()?;
    Duration::try_from_secs_f64(seconds).ok()
}

fn failed() -> ApiError {
    ApiError::new(StatusCode::BAD_GATEWAY, "Browser rendering failed")
}

fn offline_timeout(seconds: Option<&str>) -> Option<Duration> {
    let timeout = seconds
        .and_then(|value| value.trim().parse::<f64>().ok())
        .and_then(|value| Duration::try_from_secs_f64(value).ok())
        .unwrap_or(Duration::from_secs(40));
    (!timeout.is_zero()).then_some(timeout)
}

pub(super) async fn browser_token() -> Result<String, ApiError> {
    let token = tokio::fs::read_to_string("/run/galaris-browser/token")
        .await
        .map_err(|_| failed())?;
    if token.trim().len() < 16 {
        return Err(failed());
    }
    Ok(token)
}

pub(crate) async fn render_browser(
    operation: &'static str,
    body: Value,
    limit: usize,
) -> Result<Vec<u8>, ApiError> {
    match request(operation, body, limit).await? {
        Reply::Data(bytes) => Ok(bytes),
        Reply::Refused(_) | Reply::Failure(_) => Err(failed()),
    }
}

pub(super) enum Reply {
    Data(Vec<u8>),
    Refused(&'static str),
    Failure(&'static str),
}

fn transport_failure(error: &reqwest::Error) -> Reply {
    Reply::Failure(if error.is_timeout() {
        "Browser executor timeout. The action outcome is unknown."
    } else if error.is_connect() {
        "Browser executor connection failed."
    } else {
        "Browser executor transport failed. The action outcome is unknown."
    })
}

// Only these executor responses establish that the requested operation did
// not run. A generic 502 or a lost response may follow a real browser effect.
fn refusal(operation: &str, action: &str, status: StatusCode, bytes: &[u8]) -> Option<&'static str> {
    let value: Value = serde_json::from_slice(bytes).ok()?;
    match (operation, action, status, value["error"]["code"].as_str()?) {
        ("action" | "close", _, StatusCode::NOT_FOUND, "session_not_found") =>
            Some("session_not_found"),
        ("open", _, StatusCode::SERVICE_UNAVAILABLE, "capacity_reached") =>
            Some("capacity_reached"),
        ("open", _, StatusCode::BAD_GATEWAY, "dns_failed")
        | ("action", "navigate", StatusCode::BAD_GATEWAY, "dns_failed") => Some("dns_failed"),
        _ => None,
    }
}

pub(super) async fn request(
    operation: &'static str,
    mut body: Value,
    limit: usize,
) -> Result<Reply, ApiError> {
    if !matches!(
        operation,
        "render-pdf"
            | "render-model-thumbnail"
            | "render-svg-thumbnail"
            | "render-html"
            | "open"
            | "action"
            | "close-owner"
            | "close"
    ) {
        return Err(failed());
    }
    let token = browser_token().await?;
    let mut client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none());
    if let Some(timeout) = body.get_mut("settings").and_then(take_executor_timeout) {
        // As in the original browser client, allow a transfer to keep
        // progressing beyond a single read timeout.
        client = client.connect_timeout(timeout).read_timeout(timeout);
        body["executor_timeout_seconds"] = json!(timeout.as_secs_f64());
    } else if matches!(
        operation,
        "render-pdf" | "render-model-thumbnail" | "render-svg-thumbnail"
    ) && let Some(timeout) = offline_timeout(
        std::env::var("BROWSER_RENDER_TIMEOUT_SECONDS").ok().as_deref(),
    ) {
        // A stalled executor may never even start the Chromium job.
        client = client.connect_timeout(timeout).read_timeout(timeout);
    }
    let client = client.build().map_err(|_| failed())?;
    let response = client
        .post(format!("http://browser-executor:3000/v1/{operation}"))
        .header("x-galaris-browser-token", token.trim())
        .header("content-type", "application/json")
        .body(body.to_string())
        .send()
        .await;
    let mut response = match response {
        Ok(response) => response,
        Err(error) => return Ok(transport_failure(&error)),
    };
    let status = response.status();
    if (!status.is_success() && !matches!(operation, "open" | "action" | "close"))
        || response
            .content_length()
            .is_some_and(|size| size > limit as u64)
    {
        return Err(failed());
    }
    let mut bytes = Vec::new();
    loop {
        let chunk = match response.chunk().await {
            Ok(Some(chunk)) => chunk,
            Ok(None) => break,
            Err(error) => return Ok(transport_failure(&error)),
        };
        if chunk.len() > limit - bytes.len() {
            return Err(failed());
        }
        bytes.try_reserve(chunk.len()).map_err(|_| failed())?;
        bytes.extend_from_slice(&chunk);
    }
    if !status.is_success() {
        if let Some(code) = refusal(operation, body["action"].as_str().unwrap_or_default(), status, &bytes) {
            return Ok(Reply::Refused(code));
        }
        return Ok(Reply::Failure(match status.as_u16() {
            400 => "Browser executor rejected the request (HTTP 400).",
            401 => "Browser executor authentication failed (HTTP 401).",
            403 => "Browser executor denied access (HTTP 403).",
            404 => "Browser executor returned an unexpected HTTP 404.",
            409 => "Browser executor reported a changed observation (HTTP 409).",
            502 => {
                let error = serde_json::from_slice::<Value>(&bytes).unwrap_or_default();
                match error["error"]["reason"].as_str() {
                    Some("timeout") => "Browser page timeout (HTTP 502). The action outcome is unknown.",
                    Some("target_closed") => "Browser target closed during the operation (HTTP 502).",
                    Some("ERR_CONNECTION_REFUSED") => "Browser destination refused the connection (HTTP 502).",
                    Some("ERR_NAME_NOT_RESOLVED") => "Browser destination name resolution failed (HTTP 502).",
                    Some("ERR_TIMED_OUT" | "ERR_CONNECTION_TIMED_OUT") => "Browser destination timeout (HTTP 502).",
                    Some("ERR_TUNNEL_CONNECTION_FAILED") => "Browser proxy tunnel failed (HTTP 502).",
                    _ => "Browser executor returned HTTP 502. The action outcome is unknown.",
                }
            }
            503 => "Browser executor unavailable (HTTP 503).",
            _ => "Browser executor returned an unexpected HTTP error.",
        }));
    }
    Ok(Reply::Data(bytes))
}

#[test]
fn browser_refusals_require_a_matching_operation_status_and_code() {
    let missing = br#"{"error":{"code":"session_not_found"}}"#;
    let dns = br#"{"error":{"code":"dns_failed"}}"#;
    let busy = br#"{"error":{"code":"capacity_reached"}}"#;
    let gateway = StatusCode::BAD_GATEWAY;
    let absent = StatusCode::NOT_FOUND;
    assert_eq!(refusal("action", "content", absent, missing), Some("session_not_found"));
    assert_eq!(refusal("open", "", gateway, dns), Some("dns_failed"));
    assert_eq!(refusal("action", "navigate", gateway, dns), Some("dns_failed"));
    assert_eq!(refusal("open", "", StatusCode::SERVICE_UNAVAILABLE, busy), Some("capacity_reached"));
    assert_eq!(refusal("action", "click", gateway, dns), None);
    assert_eq!(refusal("action", "navigate", gateway, br#"{"error":{"code":"browser_failed"}}"#), None);
    assert_eq!(refusal("action", "navigate", gateway, missing), None);
    assert_eq!(refusal("action", "content", absent, b"Not found"), None);
}

#[test]
fn offline_transport_honors_the_render_timeout() {
    assert_eq!(offline_timeout(None), Some(Duration::from_secs(40)));
    assert_eq!(offline_timeout(Some("")), Some(Duration::from_secs(40)));
    assert_eq!(offline_timeout(Some("0")), None);
    assert_eq!(offline_timeout(Some("2.5")), Some(Duration::from_millis(2500)));
}
