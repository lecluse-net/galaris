//! Standalone composition of the Goal and Document read ports.

use axum::{
    Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Json, Response},
    routing::get,
};
use galaris_database::{Error, PgConnection, PgPool};
use galaris_document::goal_tracking::{self, TrackingRead};
use galaris_goal::detail::{self, READ_PRIVILEGES};
use galaris_http::{ApplicationReads, reject_method, secure_routes};
use serde_json::{Value, json};

pub fn router(reader: PgPool) -> Router {
    secure_routes(
        Router::new()
            .route(
                "/api/goals/{goal_id}",
                get(read).head(reject_method).fallback(reject_method),
            )
            .with_state(ApplicationReads::new(reader)),
    )
}

/// Same current Goal and referring-Agent scope as the normal browser read.
pub(crate) async fn project_update(
    connection: &mut PgConnection,
    user: i32,
    codes: &[String],
    id: &str,
) -> Result<Option<Value>, Error> {
    let Some(goal) = detail::read(connection, id, user, codes).await? else {
        return Ok(None);
    };
    let TrackingRead::Inline(body) = goal_tracking::read_inline(connection, goal.tracking_id()).await? else {
        return Ok(None);
    };
    let mut value = goal.with_tracking(body);
    if let Some(fields) = value.as_object_mut() {
        fields.remove("category_id");
    }
    Ok(Some(value))
}

async fn read(
    State(api): State<ApplicationReads>,
    headers: HeaderMap,
    Path(raw): Path<String>,
) -> Response {
    // These are static legacy routes, not malformed Goal ids. Leave them
    // intentionally outside this standalone composition.
    if matches!(
        raw.as_str(),
        "categories" | "runtime-status" | "settings" | "tree" | "agenda" | "process-options"
    ) {
        return (StatusCode::NOT_FOUND, Json(json!({"detail": "Not Found"}))).into_response();
    }
    api.authorized_response(&headers, READ_PRIVILEGES, move |connection, caller| Box::pin(async move {
        let Some(id) = uuid(&raw) else {
            return Ok((StatusCode::UNPROCESSABLE_ENTITY, Json(json!({"detail": [{
                "loc": ["path", "goal_id"], "type": "uuid_parsing", "msg": "Input should be a valid UUID",
            }]}))).into_response());
        };
        let Some(goal) = detail::read(connection, id, caller.identity.user_id, &caller.codes).await? else {
            return Ok((StatusCode::NOT_FOUND, Json(json!({"detail": "Goal not found"}))).into_response());
        };
        // The Goal scope, tracking pointer and body belong to the same
        // read-only snapshot. An unsupported provider is not a blank body.
        Ok(match goal_tracking::read_inline(connection, goal.tracking_id()).await? {
            TrackingRead::Inline(body) => Json(goal.with_tracking(body)).into_response(),
            TrackingRead::OtherStorage => (StatusCode::NOT_IMPLEMENTED, Json(json!({
                "detail": "The tracking storage provider is not available on the native Goal read",
            }))).into_response(),
            TrackingRead::MissingOrInvalid => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        })
    })).await
}

fn uuid(raw: &str) -> Option<&str> {
    let value = raw
        .strip_prefix("urn:uuid:")
        .or_else(|| raw.strip_prefix('{')?.strip_suffix('}'))
        .unwrap_or(raw);
    match value.len() {
        32 if value.bytes().all(|byte| byte.is_ascii_hexdigit()) => Some(value),
        36 if value.bytes().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        }) =>
        {
            Some(value)
        }
        _ => None,
    }
}
