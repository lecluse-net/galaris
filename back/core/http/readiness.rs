use std::collections::BTreeMap;
use std::future::Future;
use std::time::Duration;

use axum::extract::State;
use axum::http::{HeaderName, HeaderValue, StatusCode, header};
use axum::middleware;
use axum::response::{IntoResponse, Json, Response};
use axum::routing::get;
use axum::Router;
use serde::Serialize;

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum CheckStatus {
    Ok,
    Error,
}

/// Public component state. Connection diagnostics and credentials never enter this contract.
#[derive(Clone, Copy, Serialize)]
pub struct Check {
    status: CheckStatus,
    critical: bool,
    restarts: u64,
}

impl Check {
    pub fn new(healthy: bool, critical: bool, restarts: u64) -> Self {
        Self {
            status: if healthy { CheckStatus::Ok } else { CheckStatus::Error },
            critical,
            restarts,
        }
    }
}

/// A snapshot provided by the runtime responsible for this server instance.
pub struct Readiness {
    pub checks: BTreeMap<String, Check>,
    pub loop_lag: Duration,
    pub monitor_age: Duration,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Ready,
    Degraded,
    NotReady,
}

#[derive(Serialize)]
struct ReadinessResponse {
    status: Status,
    checks: BTreeMap<String, Check>,
    loop_lag_seconds: f64,
    monitor_age_seconds: f64,
}

#[derive(Serialize)]
struct LivenessResponse {
    status: &'static str,
}

#[derive(Serialize)]
pub(crate) struct HttpError {
    pub(crate) detail: &'static str,
}

pub fn router<F, Fut>(readiness: F) -> Router
where
    F: Fn() -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = Readiness> + Send + 'static,
{
    Router::new()
        .route("/api/health", get(live).head(method_not_allowed).fallback(method_not_allowed))
        .route("/api/health/live", get(live).head(method_not_allowed).fallback(method_not_allowed))
        .route("/api/health/ready", get(ready::<F, Fut>).head(method_not_allowed).fallback(method_not_allowed))
        .layer(middleware::map_response(security_headers))
        .with_state(readiness)
}

async fn live() -> Json<LivenessResponse> {
    Json(LivenessResponse { status: "ok" })
}

async fn ready<F, Fut>(State(probe): State<F>) -> (StatusCode, Json<ReadinessResponse>)
where
    F: Fn() -> Fut + Send + Sync,
    Fut: Future<Output = Readiness> + Send,
{
    let readiness = probe().await;
    let mut status = Status::Ready;
    for check in readiness.checks.values() {
        if matches!(check.status, CheckStatus::Error) {
            if check.critical {
                status = Status::NotReady;
                break;
            }
            status = Status::Degraded;
        }
    }
    let code = if matches!(status, Status::NotReady) {
        StatusCode::SERVICE_UNAVAILABLE
    } else {
        StatusCode::OK
    };
    (code, Json(ReadinessResponse {
        status,
        checks: readiness.checks,
        loop_lag_seconds: readiness.loop_lag.as_secs_f64(),
        monitor_age_seconds: readiness.monitor_age.as_secs_f64(),
    }))
}

pub(crate) async fn method_not_allowed() -> impl IntoResponse {
    (
        StatusCode::METHOD_NOT_ALLOWED,
        [(header::ALLOW, "GET")],
        Json(HttpError { detail: "Method Not Allowed" }),
    )
}

pub(crate) async fn security_headers(mut response: Response) -> Response {
    let headers = response.headers_mut();
    for (name, value) in [
        ("x-content-type-options", "nosniff"),
        ("x-frame-options", "DENY"),
        ("x-xss-protection", "1; mode=block"),
        ("strict-transport-security", "max-age=31536000; includeSubDomains"),
        ("referrer-policy", "same-origin"),
        (
            "content-security-policy",
            "default-src 'self'; img-src 'self' data: https://cdn.jsdelivr.net; script-src 'self' 'unsafe-inline' https://cdn.jsdelivr.net; style-src 'self' 'unsafe-inline' https://cdn.jsdelivr.net;",
        ),
        ("permissions-policy", "camera=(), microphone=(), geolocation=(), browsing-topics=()"),
    ] {
        headers
            .entry(HeaderName::from_static(name))
            .or_insert(HeaderValue::from_static(value));
    }
    if headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|media| media.trim().eq_ignore_ascii_case("image/svg+xml"))
    {
        // A directly navigated uploaded SVG must never run with application
        // origin privileges, even when a content route set its own CSP.
        headers.insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static(
                "sandbox; default-src 'none'; style-src 'unsafe-inline'; img-src data:",
            ),
        );
    }
    response
}

#[cfg(test)]
mod response_policy_tests {
    use super::*;

    #[tokio::test]
    async fn svg_is_sandboxed_even_when_a_handler_sets_its_own_policy() {
        let response = (
            [
                (header::CONTENT_TYPE, "Image/SVG+XML; charset=utf-8"),
                (header::CONTENT_SECURITY_POLICY, "default-src 'self'"),
            ],
            "<svg xmlns=\"http://www.w3.org/2000/svg\"/>",
        )
            .into_response();
        let response = security_headers(response).await;
        let policy = response.headers()[header::CONTENT_SECURITY_POLICY]
            .to_str()
            .unwrap();
        assert!(
            policy
                .split(';')
                .any(|directive| directive.trim() == "sandbox")
        );
        assert!(
            policy
                .split(';')
                .any(|directive| directive.trim() == "default-src 'none'")
        );
    }
}
