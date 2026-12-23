//! Bounded rendering transport for authorized local content and owner-scoped captures.
use crate::core::http::ApiError;
use crate::core::params;
use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};
use std::{collections::BTreeMap, time::Duration};

const SETTINGS: &[&str] = &[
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
        let value = params::normalized_runtime_value(name, stored)
            .and_then(|v| v.parse::<u64>().ok())
            .ok_or_else(ApiError::internal)?;
        settings[key] = json!(value);
    }
    Ok(settings)
}

fn failed() -> ApiError {
    ApiError::new(StatusCode::BAD_GATEWAY, "Browser rendering failed")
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
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(40))
        .build()
        .map_err(|_| failed())?;
    let mut response = client
        .post(format!("http://browser-executor:3000/v1/{operation}"))
        .header("x-galaris-browser-token", token.trim())
        .header("content-type", "application/json")
        .body(body.to_string())
        .send()
        .await
        .map_err(|_| failed())?;
    if !response.status().is_success()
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
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}
