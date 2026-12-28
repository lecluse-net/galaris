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
    request(operation, body, limit).await?.ok_or_else(failed)
}

/// Only an explicit executor refusal confirms that no close was dispatched.
/// A lost response or a routing 404 still has an unknown outcome.
pub(super) async fn request(
    operation: &'static str,
    mut body: Value,
    limit: usize,
) -> Result<Option<Vec<u8>>, ApiError> {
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
    let mut response = client
        .post(format!("http://browser-executor:3000/v1/{operation}"))
        .header("x-galaris-browser-token", token.trim())
        .header("content-type", "application/json")
        .body(body.to_string())
        .send()
        .await
        .map_err(|_| failed())?;
    let missing = operation == "close" && response.status() == StatusCode::NOT_FOUND;
    if (!response.status().is_success() && !missing)
        || response
            .content_length()
            .is_some_and(|size| size > limit as u64)
    {
        return Err(failed());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| failed())? {
        if chunk.len() > limit - bytes.len() {
            return Err(failed());
        }
        bytes.try_reserve(chunk.len()).map_err(|_| failed())?;
        bytes.extend_from_slice(&chunk);
    }
    if missing {
        let value: Value = serde_json::from_slice(&bytes).map_err(|_| failed())?;
        if value["error"]["code"] != "session_not_found" {
            return Err(failed());
        }
        return Ok(None);
    }
    Ok(Some(bytes))
}

#[test]
fn offline_transport_honors_the_render_timeout() {
    assert_eq!(offline_timeout(None), Some(Duration::from_secs(40)));
    assert_eq!(offline_timeout(Some("")), Some(Duration::from_secs(40)));
    assert_eq!(offline_timeout(Some("0")), None);
    assert_eq!(offline_timeout(Some("2.5")), Some(Duration::from_millis(2500)));
}
