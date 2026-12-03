//! Standalone HTTP binding for the operational Dashboard.

use axum::{
    Router,
    extract::State,
    http::{HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Json, Response},
    routing::get,
};
use galaris_dashboard::{self as dashboard, Month, MonthError};
use galaris_database::PgPool;
use galaris_http::{ApplicationReads, query_fields, reject_method, secure_routes};
use serde_json::json;

pub fn router(reader: PgPool) -> Router {
    secure_routes(
        Router::new()
            .route(
                "/api/dashboard",
                get(show).head(reject_method).fallback(reject_method),
            )
            .with_state(ApplicationReads::new(reader)),
    )
}

async fn show(State(api): State<ApplicationReads>, headers: HeaderMap, uri: Uri) -> Response {
    api.authorized_response(&headers, dashboard::ACCESS, move |db, caller| {
        Box::pin(async move {
            let fields = query_fields(uri.query());
            let month = if let Some(raw) = fields.get("month") {
                match Month::parse(raw) {
                    Ok(month) => Some(month),
                    Err(error) => return Ok(invalid_month(raw, error)),
                }
            } else {
                None
            };
            let result = dashboard::read(
                db,
                month,
                &dashboard::timezone(),
                caller.identity.user_id,
                &caller.codes,
            )
            .await?;
            Ok(Json(result).into_response())
        })
    })
    .await
}

fn invalid_month(raw: &str, error: MonthError) -> Response {
    let body = match error {
        MonthError::Format => {
            let message = format!("String should match pattern '{}'", dashboard::MONTH_PATTERN);
            let message = if raw.is_empty() {
                message
            } else {
                message.replace(raw, "<redacted>")
            };
            json!({"detail":[{
                "type": "string_pattern_mismatch",
                "loc": ["query", "month"],
                "msg": message,
            }]})
        }
        MonthError::Year(year) => json!({"detail":format!("year must be in 1..9999, not {year}")}),
    };
    (StatusCode::UNPROCESSABLE_ENTITY, Json(body)).into_response()
}
