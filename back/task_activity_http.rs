//! Standalone HTTP binding of the browser's read-only activity batch.

use std::collections::BTreeSet;

use axum::{
    Router,
    body::to_bytes,
    extract::{Request, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Json, Response},
    routing::post,
};
use galaris_database::PgPool;
use galaris_http::{ApplicationReads, reject_method, secure_routes};
use galaris_task::{
    activity_read,
    recent_read::{READ_PRIVILEGES, uuid},
};
use serde_json::{Value, json};

pub fn router(reader: PgPool) -> Router {
    secure_routes(
        Router::new()
            .route("/api/tasks/activity", post(read).fallback(reject_method))
            .with_state(ApplicationReads::new(reader)),
    )
}

async fn read(
    State(api): State<ApplicationReads>,
    headers: HeaderMap,
    request: Request,
) -> Response {
    // Reject anonymous or forbidden callers before buffering input; do not
    // hold a pooled connection while the browser is sending the body.
    if let Err(denial) = api.authorize(&headers, READ_PRIVILEGES).await {
        return denial;
    }
    let ids = match input(request).await {
        Ok(ids) => ids,
        Err(error) => return error,
    };
    api.authorized_response(&headers, READ_PRIVILEGES, move |connection, caller| {
        Box::pin(async move {
            Ok(Json(
                activity_read::read(connection, caller.identity.user_id, &caller.codes, &ids)
                    .await?,
            )
            .into_response())
        })
    })
    .await
}

async fn input(request: Request) -> Result<Vec<String>, Response> {
    let json_type = request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .map(|value| {
            value
                .split(';')
                .next()
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase()
        });
    let body = to_bytes(request.into_body(), 64 * 1024)
        .await
        .map_err(|_| {
            (
                StatusCode::PAYLOAD_TOO_LARGE,
                Json(json!({"detail":"Request body is too large"})),
            )
                .into_response()
        })?;
    if body.is_empty() {
        return Err(invalid(vec![issue(
            json!(["body"]),
            "missing",
            "Field required",
        )]));
    }
    if json_type
        .as_deref()
        .is_some_and(|kind| !(kind == "application/json" || kind.ends_with("+json")))
    {
        return Err(invalid(vec![issue(
            json!(["body"]),
            "model_attributes_type",
            "Input should be a valid dictionary or object to extract fields from",
        )]));
    }
    let value: Value = serde_json::from_slice(&body).map_err(|error| {
        invalid(vec![issue(
            json!(["body", error.column().saturating_sub(1)]),
            "json_invalid",
            "JSON decode error",
        )])
    })?;
    if value.is_null() {
        return Err(invalid(vec![issue(
            json!(["body"]),
            "missing",
            "Field required",
        )]));
    }
    if !value.is_object() {
        return Err(invalid(vec![issue(
            json!(["body"]),
            "model_attributes_type",
            "Input should be a valid dictionary or object to extract fields from",
        )]));
    }
    let Some(list) = value.get("task_ids") else {
        return Err(invalid(vec![issue(
            json!(["body", "task_ids"]),
            "missing",
            "Field required",
        )]));
    };
    let Some(ids) = list.as_array() else {
        return Err(invalid(vec![issue(
            json!(["body", "task_ids"]),
            "list_type",
            "Input should be a valid list",
        )]));
    };
    if ids.is_empty() {
        return Err(invalid(vec![issue(
            json!(["body", "task_ids"]),
            "too_short",
            "List should have at least 1 item after validation, not 0",
        )]));
    }
    if ids.len() > activity_read::MAX_TASKS {
        return Err(invalid(vec![issue(
            json!(["body", "task_ids"]),
            "too_long",
            format!(
                "List should have at most {} items after validation, not {}",
                activity_read::MAX_TASKS,
                ids.len()
            ),
        )]));
    }
    let mut seen = BTreeSet::new();
    let mut result = Vec::with_capacity(ids.len());
    let mut errors = Vec::new();
    for (index, value) in ids.iter().enumerate() {
        if let Some(raw) = value.as_str() {
            if let Some(id) = uuid(raw) {
                if seen.insert(id.clone()) {
                    result.push(id);
                }
            } else {
                errors.push(issue(
                    json!(["body", "task_ids", index]),
                    "uuid_parsing",
                    "Input should be a valid UUID",
                ));
            }
        } else {
            errors.push(issue(
                json!(["body", "task_ids", index]),
                "uuid_type",
                "UUID input should be a string, bytes or UUID object",
            ));
        }
    }
    if errors.is_empty() {
        Ok(result)
    } else {
        Err(invalid(errors))
    }
}

fn issue(location: Value, kind: &str, message: impl Into<String>) -> Value {
    json!({"loc":location,"type":kind,"msg":message.into()})
}

fn invalid(errors: Vec<Value>) -> Response {
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        Json(json!({"detail":errors})),
    )
        .into_response()
}
