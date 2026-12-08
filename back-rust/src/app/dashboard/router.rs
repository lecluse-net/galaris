use std::collections::HashMap;

use axum::{
    Extension, Json, Router,
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
};
use chrono::Utc;
use chrono_tz::Tz;
use serde_json::json;

use super::{calendar, privileges::ACCESS, service};
use crate::core::{
    authorize,
    http::{ApiError, AppState},
    user::Actor,
};

pub(crate) fn routes() -> Router<AppState> {
    routes_for(calendar::configured_timezone())
}

fn routes_for(timezone: Tz) -> Router<AppState> {
    Router::new()
        .route("/api/dashboard", get(read))
        .layer(Extension(timezone))
}

async fn read(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Extension(timezone): Extension<Tz>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    const MONTH_PATTERN: &str = r"^\d{4}-(0[1-9]|1[0-2])$";
    authorize::require_any(&state.pool, &actor, &headers, &[ACCESS]).await?;
    let parameter = query.get("month").map(String::as_str);
    let month = match calendar::Month::parse(parameter, timezone, Utc::now()) {
        Ok(month) => month,
        Err(calendar::InvalidMonth::Format) => {
            let mut message = format!("String should match pattern '{MONTH_PATTERN}'");
            if let Some(submitted) = parameter.filter(|value| !value.is_empty()) {
                message = message.replace(submitted, "<redacted>");
            }
            return Ok((
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(json!({"detail":[{
                    "type":"string_pattern_mismatch",
                    "loc":["query","month"],
                    "msg":message,
                }]})),
            )
                .into_response());
        }
        Err(calendar::InvalidMonth::Year(year)) => {
            return Err(ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("year must be in 1..9999, not {year}"),
            ));
        }
        Err(calendar::InvalidMonth::Overflow) => {
            return Ok((StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error").into_response());
        }
    };
    let mut tx = state.pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    if !authorize::check_any_in(&mut *tx, &actor, &[ACCESS]).await? {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Dashboard access denied",
        ));
    }
    let global = authorize::check_any_in(&mut *tx, &actor, &["AGENT_MANAGE_ALL"]).await?;
    let result = service::read(&mut tx, month, (!global).then_some(actor.user.id)).await?;
    tx.commit().await?;
    Ok(Json(result).into_response())
}

#[cfg(test)]
mod tests;
