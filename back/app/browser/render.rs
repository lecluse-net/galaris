//! Bounded rendering transport for authorized local content and owner-scoped captures.
use crate::core::http::ApiError;
use crate::core::params;
use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::PgConnection;
pub(crate) async fn settings(db: &mut PgConnection) -> Result<Value, ApiError> {
    let mut settings = json!({});
    for key in [
        "session_ttl_seconds",
        "max_sessions",
        "content_max_chars",
        "html_max_bytes",
        "screenshot_tile_height",
        "screenshot_max_tiles",
        "screenshot_max_total_bytes",
        "viewport_width",
        "viewport_height",
    ] {
        let name = format!("BROWSER_{}", key.to_ascii_uppercase());
        let stored = params::stored_value_in(&mut *db, &name).await?;
        let value = params::normalized_runtime_value(&name, stored.as_deref())
            .and_then(|v| v.parse::<u64>().ok())
            .ok_or_else(ApiError::internal)?;
        settings[key] = json!(value);
    }
    Ok(settings)
}

use std::time::Duration;

fn failed() -> ApiError {
    ApiError::new(StatusCode::BAD_GATEWAY, "Browser rendering failed")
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
    let token = tokio::fs::read_to_string("/run/galaris-browser/token")
        .await
        .map_err(|_| failed())?;
    if token.trim().len() < 16 {
        return Err(failed());
    }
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
