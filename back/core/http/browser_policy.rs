//! Browser response policy on the assembled HTTP router, including fallbacks.

use axum::{
    Router,
    extract::{Request, State},
    http::{HeaderValue, Method, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
};

const METHODS: &str = "DELETE, GET, HEAD, OPTIONS, PATCH, POST, PUT, QUERY";
const PRIVATE_NETWORK: &str = "access-control-request-private-network";
const PREFLIGHT_VARY: &str = "Origin, Access-Control-Request-Method, Access-Control-Request-Headers, Access-Control-Request-Private-Network";

pub(crate) fn apply(routes: Router) -> Router {
    // APP_ENV does not widen CORS. Only the exact public frontend origin is
    // allowed to read browser responses with credentials.
    let origin = match std::env::var("APP_HOST") {
        Ok(origin) => origin.parse::<HeaderValue>().ok(),
        Err(std::env::VarError::NotPresent) => {
            Some(HeaderValue::from_static("http://localhost:8484"))
        }
        Err(_) => None,
    };
    routes
        .layer(middleware::map_response(crate::readiness::security_headers))
        .layer(middleware::from_fn_with_state(origin, cors))
}

async fn cors(State(origin): State<Option<HeaderValue>>, request: Request, next: Next) -> Response {
    let received = request.headers().get(header::ORIGIN);
    let trusted = origin.filter(|allowed| {
        Some(allowed) == received && request.headers().get_all(header::ORIGIN).iter().count() == 1
    });
    if received.is_some()
        && request.method() == Method::OPTIONS
        && let Some(method) = request.headers().get(header::ACCESS_CONTROL_REQUEST_METHOD)
    {
        let failures = [
            (trusted.is_none(), "origin"),
            (
                !method
                    .to_str()
                    .is_ok_and(|method| METHODS.split(", ").any(|known| known == method)),
                "method",
            ),
            (
                request.headers().contains_key(PRIVATE_NETWORK),
                "private-network",
            ),
        ]
        .into_iter()
        .filter_map(|(failed, name)| failed.then_some(name))
        .collect::<Vec<_>>();
        let mut reply = if failures.is_empty() {
            (StatusCode::OK, "OK").into_response()
        } else {
            (
                StatusCode::BAD_REQUEST,
                format!("Disallowed CORS {}", failures.join(", ")),
            )
                .into_response()
        };
        let headers = reply.headers_mut();
        headers.append(header::VARY, HeaderValue::from_static(PREFLIGHT_VARY));
        headers.insert(
            header::ACCESS_CONTROL_ALLOW_CREDENTIALS,
            HeaderValue::from_static("true"),
        );
        headers.insert(
            header::ACCESS_CONTROL_ALLOW_METHODS,
            HeaderValue::from_static(METHODS),
        );
        headers.insert(
            header::ACCESS_CONTROL_MAX_AGE,
            HeaderValue::from_static("600"),
        );
        if let Some(requested) = request
            .headers()
            .get(header::ACCESS_CONTROL_REQUEST_HEADERS)
        {
            headers.insert(header::ACCESS_CONTROL_ALLOW_HEADERS, requested.clone());
        }
        if let Some(trusted) = trusted {
            headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, trusted);
        }
        return reply;
    }
    let has_origin = received.is_some();
    let mut reply = next.run(request).await;
    let headers = reply.headers_mut();
    headers.append(header::VARY, HeaderValue::from_static("Origin"));
    if has_origin {
        headers.insert(
            header::ACCESS_CONTROL_ALLOW_CREDENTIALS,
            HeaderValue::from_static("true"),
        );
    }
    if let Some(trusted) = trusted {
        headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, trusted);
    }
    reply
}
