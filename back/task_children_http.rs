//! Standalone HTTP binding for the Task panel's child snapshots.

use axum::{
    Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Json, Response},
    routing::get,
};
use galaris_database::PgPool;
use galaris_http::{ApplicationReads, query_fields, reject_method, secure_routes};
use galaris_task::{
    child_read,
    recent_read::{READ_PRIVILEGES, uuid},
};
use serde_json::{Value, json};

pub fn router(reader: PgPool) -> Router {
    secure_routes(
        Router::new()
            .route(
                "/api/tasks/{task_id}/children",
                get(read).head(reject_method).fallback(reject_method),
            )
            .with_state(ApplicationReads::new(reader)),
    )
}

async fn read(
    State(api): State<ApplicationReads>,
    headers: HeaderMap,
    Path(raw): Path<String>,
    uri: Uri,
) -> Response {
    api.authorized_response(&headers, READ_PRIVILEGES, move |connection, caller| {
        Box::pin(async move {
            let (id, summary) = match parse(&raw, uri.query()) {
                Ok(arguments) => arguments,
                Err(errors) => {
                    return Ok((
                        StatusCode::UNPROCESSABLE_ENTITY,
                        Json(json!({"detail": errors})),
                    )
                        .into_response());
                }
            };
            if let Some(children) = child_read::read(
                connection,
                caller.identity.user_id,
                &caller.codes,
                &id,
                summary,
            )
            .await?
            {
                return Ok(Json(children).into_response());
            }
            let message = caller
                .message(connection, "task_api.errors.not_found")
                .await?;
            Ok((StatusCode::NOT_FOUND, Json(json!({"detail": message}))).into_response())
        })
    })
    .await
}

fn parse(path: &str, query: Option<&str>) -> Result<(String, bool), Vec<Value>> {
    let mut errors = Vec::new();
    let id = uuid(path);
    if id.is_none() {
        errors.push(validation(
            "path",
            "task_id",
            "uuid_parsing",
            "Input should be a valid UUID",
            path,
        ));
    }
    let query = query_fields(query);
    let summary = match query.get("summary").map(String::as_str) {
        None => false,
        Some(raw) => match raw.to_ascii_lowercase().as_str() {
            "1" | "true" | "on" | "yes" | "t" | "y" => true,
            "0" | "false" | "off" | "no" | "f" | "n" => false,
            _ => {
                errors.push(validation(
                    "query",
                    "summary",
                    "bool_parsing",
                    "Input should be a valid boolean, unable to interpret input",
                    raw,
                ));
                false
            }
        },
    };
    match (errors.is_empty(), id) {
        (true, Some(id)) => Ok((id, summary)),
        _ => Err(errors),
    }
}

fn validation(source: &str, field: &str, kind: &str, message: &str, raw: &str) -> Value {
    let message = if raw.is_empty() {
        message.to_owned()
    } else {
        message.replace(raw, "<redacted>")
    };
    json!({"loc": [source, field], "type": kind, "msg": message})
}
