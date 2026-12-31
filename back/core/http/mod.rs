use std::sync::Arc;

use axum::{
    Json,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Serialize;
use serde_json::json;
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;

use super::crypto::Encryption;

pub(crate) mod rate_limit;
pub(crate) mod body;
pub(crate) mod performance;
pub(crate) mod openapi;
#[cfg(target_os = "linux")]
pub(crate) mod file_response;

/// Include the reply body in a short HTTP exchange's deadline.
pub(crate) fn control_request(
    request: reqwest::RequestBuilder,
    default: u32,
) -> reqwest::RequestBuilder {
    control_request_after(request, default, std::time::Duration::ZERO)
}

pub(crate) fn control_request_after(
    request: reqwest::RequestBuilder,
    default: u32,
    server_wait: std::time::Duration,
) -> reqwest::RequestBuilder {
    match crate::core::settings::remote_control_timeout(default) {
        Some(duration) => request.timeout(server_wait.saturating_add(duration)),
        None => request,
    }
}

/// Collect a body only when the consumer needs the complete value. Grow from
/// received chunks, without allocating from an untrusted Content-Length.
pub(crate) async fn read_body(body: axum::body::Body) -> Result<Vec<u8>, ApiError> {
    use futures_util::StreamExt;

    let mut stream = body.into_data_stream();
    let mut data = Vec::new();
    let mut memory = super::buffers::Reservation::default();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|_| {
            ApiError::new(StatusCode::BAD_REQUEST, "Could not read the request body")
        })?;
        if !memory.grow(chunk.len()) {
            return Err(ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "Insufficient buffer memory"));
        }
        data.try_reserve(chunk.len())
            .map_err(|_| ApiError::internal())?;
        data.extend_from_slice(&chunk);
    }
    Ok(data)
}

#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub encryption: Option<Arc<Encryption>>,
    pub secure_cookies: bool,
    pub shutdown: CancellationToken,
}

impl axum::extract::FromRef<AppState> for sea_orm::DatabaseConnection {
    fn from_ref(state: &AppState) -> Self {
        state.pool.clone().into()
    }
}

#[derive(Debug)]
pub struct ApiError {
    status: StatusCode,
    detail: ErrorDetail,
    code: Option<&'static str>,
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
enum ErrorDetail {
    Message(String),
    Validation([ValidationIssue; 1]),
}

#[derive(Debug, Serialize)]
struct ValidationIssue {
    loc: Vec<&'static str>,
    msg: &'static str,
    #[serde(rename = "type")]
    kind: &'static str,
}

impl ApiError {
    pub fn new(status: StatusCode, detail: impl Into<String>) -> Self {
        Self {
            status,
            detail: ErrorDetail::Message(detail.into()),
            code: None,
        }
    }

    pub(crate) fn with_code(mut self, code: &'static str) -> Self {
        self.code = Some(code);
        self
    }

    /// Opt in to the legacy field-validation envelope using only static metadata.
    /// Do not pass submitted values or parser diagnostics to an error response.
    pub(crate) fn body_validation(
        field: &'static str,
        kind: &'static str,
        msg: &'static str,
    ) -> Self {
        Self::validation(vec!["body", field], kind, msg)
    }

    pub(crate) fn invalid_body(kind: &'static str, msg: &'static str) -> Self {
        Self::validation(vec!["body"], kind, msg)
    }

    pub(crate) fn path_validation(
        field: &'static str,
        kind: &'static str,
        msg: &'static str,
    ) -> Self {
        Self::validation(vec!["path", field], kind, msg)
    }

    fn validation(loc: Vec<&'static str>, kind: &'static str, msg: &'static str) -> Self {
        Self {
            status: StatusCode::UNPROCESSABLE_ENTITY,
            code: None,
            detail: ErrorDetail::Validation([ValidationIssue { loc, msg, kind }]),
        }
    }

    pub(crate) fn status(&self) -> StatusCode {
        self.status
    }

    pub fn internal() -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error")
    }

    pub fn unauthenticated(headers: &HeaderMap) -> Self {
        Self::new(
            StatusCode::UNAUTHORIZED,
            localized(
                headers,
                [
                    "Not authenticated",
                    "Authentification requise",
                    "尚未通过身份验证",
                ],
            ),
        )
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(error: sqlx::Error) -> Self {
        tracing::error!(cause = %super::dbadmin::DbAdminError::from(error), "API database operation failed");
        Self::internal()
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut body = json!({"detail":self.detail});
        if let Some(code) = self.code {
            body["code"] = json!(code);
        }
        let mut response = (self.status, Json(body)).into_response();
        if self.status == StatusCode::UNAUTHORIZED {
            response.headers_mut().insert(
                header::WWW_AUTHENTICATE,
                header::HeaderValue::from_static("Bearer"),
            );
        }
        response
    }
}

pub(crate) fn query_flag(value: Option<&str>) -> Result<Option<bool>, ApiError> {
    match value.map(str::to_ascii_lowercase).as_deref() {
        None => Ok(None),
        Some("true" | "1" | "yes" | "y" | "on" | "t") => Ok(Some(true)),
        Some("false" | "0" | "no" | "n" | "off" | "f") => Ok(Some(false)),
        _ => Err(ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid boolean query parameter")),
    }
}

pub fn localized<'a>(headers: &HeaderMap, translations: [&'a str; 3]) -> &'a str {
    let language = headers
        .get(header::ACCEPT_LANGUAGE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    match language
        .split(['-', ',', ';'])
        .next()
        .unwrap_or_default()
        .trim()
    {
        "fr" => translations[1],
        "zh" => translations[2],
        _ => translations[0],
    }
}

// Pydantic preserves all six digits for non-zero PostgreSQL microseconds.
pub(crate) fn timestamp<S: serde::Serializer>(
    value: &chrono::DateTime<chrono::Utc>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    let precision = if value.timestamp_subsec_micros() == 0 {
        chrono::SecondsFormat::Secs
    } else {
        chrono::SecondsFormat::Micros
    };
    serializer.serialize_str(&value.to_rfc3339_opts(precision, true))
}

pub(crate) fn optional_timestamp<S: serde::Serializer>(
    value: &Option<chrono::DateTime<chrono::Utc>>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    match value {
        Some(value) => timestamp(value, serializer),
        None => serializer.serialize_none(),
    }
}

pub(crate) mod remote_json;
