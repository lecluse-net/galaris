//! Public OAuth client documents. Never derive the client identity from request headers.
use axum::{
    Json, Router,
    extract::{Path, State},
    routing::get,
};
use serde_json::{Value, json};
use url::Url;

use crate::core::http::{ApiError, AppState};

const METADATA: &str = "/api/connections/oauth/client-metadata";
const CALLBACK: &str = "/connection/oauth-callback";
const RELAY: &str = "http://127.0.0.1:3334/oauth/callback";

pub(crate) fn metadata_routes(app_host: String) -> Router<AppState> {
    Router::new()
        .route(METADATA, get(public))
        .route(
            "/api/connections/oauth/client-metadata/loopback/{scheme}/{host}/{port}",
            get(loopback),
        )
        .with_state(app_host)
}

fn document(base: &str, suffix: &str, redirects: &[&str]) -> Result<Json<Value>, ApiError> {
    let base = base.trim_end_matches('/');
    let origin = Url::parse(base).map_err(|_| ApiError::internal())?;
    if !matches!(origin.scheme(), "http" | "https")
        || !origin.username().is_empty()
        || origin.password().is_some()
        || origin.query().is_some()
        || origin.fragment().is_some()
    {
        return Err(ApiError::internal());
    }
    Ok(Json(json!({
        "client_id": format!("{base}{METADATA}{suffix}"),
        "client_name": "Galaris",
        "redirect_uris": redirects,
        "grant_types": ["authorization_code", "refresh_token", "urn:ietf:params:oauth:grant-type:device_code"],
        "response_types": ["code"],
        "token_endpoint_auth_method": "none",
    })))
}

async fn public(State(base): State<String>) -> Result<Json<Value>, ApiError> {
    let callback = Url::parse(&format!("{}{CALLBACK}", base.trim_end_matches('/')))
        .map_err(|_| ApiError::internal())?;
    document(&base, "", &[callback.as_str(), RELAY])
}

async fn loopback(
    State(base): State<String>,
    Path((scheme, host, port)): Path<(String, String, String)>,
) -> Result<Json<Value>, ApiError> {
    if !matches!(scheme.as_str(), "http" | "https") {
        return Err(ApiError::path_validation(
            "scheme",
            "literal_error",
            "Expected http or https",
        ));
    }
    let authority = match host.as_str() {
        "localhost" | "127.0.0.1" => host.as_str(),
        "::1" => "[::1]",
        _ => {
            return Err(ApiError::path_validation(
                "host",
                "literal_error",
                "Expected a loopback host",
            ));
        }
    };
    let port = port.parse::<u16>().ok().filter(|n| *n > 0).ok_or_else(|| {
        ApiError::path_validation("port", "value_error", "Expected a port between 1 and 65535")
    })?;
    let callback = Url::parse(&format!("{scheme}://{authority}:{port}{CALLBACK}"))
        .map_err(|_| ApiError::internal())?;
    let suffix = format!("/loopback/{scheme}/{host}/{port}");
    document(&base, &suffix, &[callback.as_str()])
}

#[cfg(test)]
#[path = "tests/metadata/mod.rs"]
mod tests;
