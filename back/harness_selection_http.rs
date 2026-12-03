//! Standalone read routes for the Harness choices used by the Agent editor.

use axum::{
    Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Json, Response},
    routing::get,
};
use galaris_database::PgPool;
use galaris_harnesses::{
    selection_read::{self, CATALOGUE_ACCESS, Selection},
    status::READ_PRIVILEGES,
};
use galaris_http::{ApplicationReads, query_fields, reject_method, secure_routes};
use serde_json::json;

pub fn router(reader: PgPool) -> Router {
    secure_routes(
        Router::new()
            .route(
                "/api/harnesses/catalog",
                get(catalogue).head(reject_method).fallback(reject_method),
            )
            .route(
                "/api/harnesses/agents/{id}",
                get(selection).head(reject_method).fallback(reject_method),
            )
            .with_state(ApplicationReads::new(reader)),
    )
}

async fn selection(
    State(api): State<ApplicationReads>,
    headers: HeaderMap,
    Path(raw): Path<String>,
) -> Response {
    api.authorized_response(&headers, READ_PRIVILEGES, move |db, caller| {
        Box::pin(async move {
            let value = match integer(&raw) {
                Some(id) => {
                    selection_read::for_agent(
                        db,
                        caller.identity.user_id,
                        global(&caller.codes),
                        id,
                    )
                    .await?
                }
                None => Selection::Denied,
            };
            Ok(match value {
                Selection::Found(value) => Json(value).into_response(),
                Selection::Denied => detail(
                    StatusCode::FORBIDDEN,
                    &caller
                        .message(db, "authorize_api.errors.assertion_denied")
                        .await?,
                ),
                Selection::Missing => detail(StatusCode::NOT_FOUND, "Agent not found."),
                Selection::Conflict(reason) => detail(StatusCode::CONFLICT, reason),
            })
        })
    })
    .await
}

async fn catalogue(State(api): State<ApplicationReads>, headers: HeaderMap, uri: Uri) -> Response {
    api.authorized_response(&headers, CATALOGUE_ACCESS, move |db, caller| {
        Box::pin(async move {
            let fields = query_fields(uri.query());
            let enabled = match fields.get("enabled_only").map(String::as_str) {
                Some(value) => match value.to_ascii_lowercase().as_str() {
                    "true" | "1" | "t" | "y" | "yes" | "on" => true,
                    "false" | "0" | "f" | "n" | "no" | "off" => false,
                    _ => {
                        let message = "Input should be a valid boolean, unable to interpret input";
                        let message = if value.is_empty() {
                            message.into()
                        } else {
                            message.replace(value, "<redacted>")
                        };
                        return Ok((StatusCode::UNPROCESSABLE_ENTITY, Json(json!({"detail":[{
                        "loc":["query","enabled_only"], "type":"bool_parsing", "msg":message,
                    }]}))).into_response());
                    }
                },
                None => false,
            };
            Ok(Json(
                selection_read::catalogue(
                    db,
                    caller.identity.user_id,
                    global(&caller.codes),
                    enabled,
                )
                .await?,
            )
            .into_response())
        })
    })
    .await
}

fn global(codes: &[String]) -> bool {
    codes.iter().any(|code| code == "AGENT_MANAGE_ALL")
}

fn integer(raw: &str) -> Option<i64> {
    let value = raw.trim();
    let bytes = value.as_bytes();
    if bytes.iter().enumerate().any(|(i, b)| {
        *b == b'_'
            && (i == 0
                || !bytes[i - 1].is_ascii_digit()
                || !bytes.get(i + 1).is_some_and(u8::is_ascii_digit))
    }) {
        return None;
    }
    value.replace('_', "").parse().ok()
}

fn detail(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"detail":message}))).into_response()
}
