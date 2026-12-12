//! Bounded rendering transport for authorized local content and owner-scoped captures.
use crate::core::http::ApiError;
use axum::http::StatusCode;
use serde_json::Value;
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
