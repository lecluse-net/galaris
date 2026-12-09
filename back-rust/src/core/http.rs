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

use super::params::crypto::Encryption;

pub(crate) mod coexist_limit;
#[cfg(target_os = "linux")]
pub(crate) mod file_response;

#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub encryption: Option<Arc<Encryption>>,
    pub secure_cookies: bool,
    pub shutdown: CancellationToken,
}

#[derive(Debug)]
pub struct ApiError {
    status: StatusCode,
    detail: ErrorDetail,
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
enum ErrorDetail {
    Message(String),
    Validation([ValidationIssue; 1]),
}

#[derive(Debug, Serialize)]
struct ValidationIssue {
    loc: [&'static str; 2],
    msg: &'static str,
    #[serde(rename = "type")]
    kind: &'static str,
}

impl ApiError {
    pub fn new(status: StatusCode, detail: impl Into<String>) -> Self {
        Self {
            status,
            detail: ErrorDetail::Message(detail.into()),
        }
    }

    /// Opt in to the legacy field-validation envelope using only static metadata.
    /// Do not pass submitted values or parser diagnostics to an error response.
    pub(crate) fn body_validation(
        field: &'static str,
        kind: &'static str,
        msg: &'static str,
    ) -> Self {
        Self {
            status: StatusCode::UNPROCESSABLE_ENTITY,
            detail: ErrorDetail::Validation([ValidationIssue {
                loc: ["body", field],
                msg,
                kind,
            }]),
        }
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
        let mut response = (self.status, Json(json!({"detail":self.detail}))).into_response();
        if self.status == StatusCode::UNAUTHORIZED {
            response.headers_mut().insert(
                header::WWW_AUTHENTICATE,
                header::HeaderValue::from_static("Bearer"),
            );
        }
        response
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
