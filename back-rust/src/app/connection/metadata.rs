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
mod tests {
    use super::*;
    use sqlx::PgPool;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn coexist_public_client_accepts_only_loopback_redirects_and_no_anonymous_writes() {
        let app = crate::app::connection::coexist_routes("https://app.example.invalid/".into())
            .with_state(AppState {
                pool: PgPool::connect_lazy("postgres://localhost/unused").unwrap(),
                encryption: None,
                secure_cookies: false,
                shutdown: Default::default(),
            });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let get = |suffix: &str| {
            client
                .get(format!("{base}{METADATA}{suffix}"))
                .header("Host", "other.example.invalid")
                .send()
        };
        let public: Value = get("").await.unwrap().json().await.unwrap();
        assert_eq!(
            public,
            json!({
                "client_id": "https://app.example.invalid/api/connections/oauth/client-metadata",
                "client_name": "Galaris",
                "redirect_uris": ["https://app.example.invalid/connection/oauth-callback", "http://127.0.0.1:3334/oauth/callback"],
                "grant_types": ["authorization_code", "refresh_token", "urn:ietf:params:oauth:grant-type:device_code"],
                "response_types": ["code"],
                "token_endpoint_auth_method": "none",
            })
        );
        for (suffix, callback) in [
            (
                "/loopback/http/localhost/8484",
                "http://localhost:8484/connection/oauth-callback",
            ),
            (
                "/loopback/https/::1/443",
                "https://[::1]/connection/oauth-callback",
            ),
            (
                "/loopback/http/127.0.0.1/80",
                "http://127.0.0.1/connection/oauth-callback",
            ),
        ] {
            let local: Value = get(suffix).await.unwrap().json().await.unwrap();
            assert_eq!(
                local["client_id"],
                format!("https://app.example.invalid{METADATA}{suffix}")
            );
            assert_eq!(local["redirect_uris"], json!([callback]));
        }
        for suffix in [
            "http/other.example.invalid/80",
            "ftp/localhost/80",
            "http/localhost/0",
            "http/localhost/65536",
        ] {
            assert_eq!(
                get(&format!("/loopback/{suffix}")).await.unwrap().status(),
                422
            );
        }
        assert_eq!(
            client
                .post(format!("{base}/api/connections"))
                .json(&json!({"service_id":1,"agent_id":2}))
                .send()
                .await
                .unwrap()
                .status(),
            401
        );
        server.abort();
    }
}
