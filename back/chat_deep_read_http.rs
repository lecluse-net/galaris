//! Standalone browser reads for an authorized private Chat's Deep journal.

use axum::{
    Router,
    extract::{Path, RawQuery, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware,
    response::{IntoResponse, Json, Response},
    routing::get,
};
use galaris_chat::standalone_room_read::{Caller, READ_PRIVILEGES, native_dialogue_agent};
use galaris_conversation::deep_read;
use galaris_database::PgPool;
use galaris_http::{ApplicationReads, query_fields, reject_method, secure_routes};
use galaris_task::recent_read::uuid;
use serde_json::{Value, json};

enum Request {
    Room,
    Events {
        submission: String,
        query: Option<String>,
    },
}

pub fn router(reader: PgPool) -> Router {
    secure_routes(
        Router::new()
            .route(
                "/api/chat/rooms/{room_id}/deep",
                get(room).head(reject_method).fallback(reject_method),
            )
            .route(
                "/api/chat/rooms/{room_id}/deep/{submission_id}/events",
                get(events).head(reject_method).fallback(reject_method),
            )
            .with_state(ApplicationReads::new(reader))
            .layer(middleware::map_response(no_store)),
    )
}

async fn no_store(mut response: Response) -> Response {
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    response
}

async fn room(
    State(api): State<ApplicationReads>,
    headers: HeaderMap,
    Path(room): Path<String>,
) -> Response {
    project(api, headers, room, Request::Room).await
}

async fn events(
    State(api): State<ApplicationReads>,
    headers: HeaderMap,
    Path((room, submission)): Path<(String, String)>,
    RawQuery(query): RawQuery,
) -> Response {
    project(api, headers, room, Request::Events { submission, query }).await
}

async fn project(
    api: ApplicationReads,
    headers: HeaderMap,
    room: String,
    request: Request,
) -> Response {
    api.authorized_response(&headers, READ_PRIVILEGES, move |db, verified| {
        Box::pin(async move {
            // The legacy InternalRoomAccessAssertion also treats a malformed room
            // resource as an assertion failure, before inspecting any submission.
            let caller = Caller {
                user: verified.identity.user_id,
                codes: &verified.codes,
            };
            let Some((room, agent)) = (async {
                let Some(room) = uuid(&room) else {
                    return Ok::<_, galaris_database::Error>(None);
                };
                let access = native_dialogue_agent(db, caller, &room).await?;
                Ok(access.map(|agent| (room, agent)))
            })
            .await?
            else {
                let detail = verified
                    .message(db, "authorize_api.errors.assertion_denied")
                    .await?;
                return Ok((StatusCode::FORBIDDEN, Json(json!({"detail":detail}))).into_response());
            };
            Ok(match request {
                Request::Room => Json(
                    deep_read::room(db, &room, agent, verified.identity.user_id, |db, runs| {
                        Box::pin(galaris_incident::taskless_run_failures(db, runs))
                    })
                    .await?,
                )
                .into_response(),
                Request::Events { submission, query } => {
                    let fields = query_fields(query.as_deref());
                    let mut errors = Vec::new();
                    let submission = uuid(&submission);
                    if submission.is_none() {
                        errors.push(issue(
                            "path",
                            "submission_id",
                            "uuid_parsing",
                            "Input should be a valid UUID",
                        ));
                    }
                    let after =
                        bounded(fields.get("after"), "after", 0, None, &mut errors).unwrap_or(0);
                    let limit = bounded(fields.get("limit"), "limit", 1, Some(500), &mut errors)
                        .unwrap_or(100);
                    match submission {
                        Some(submission) if errors.is_empty() => {
                            if let Some(page) =
                                deep_read::events(db, &room, agent, &submission, after, limit)
                                    .await?
                            {
                                Json(page).into_response()
                            } else {
                                (
                                    StatusCode::NOT_FOUND,
                                    Json(json!({"detail":"Resource not found."})),
                                )
                                    .into_response()
                            }
                        }
                        _ => (
                            StatusCode::UNPROCESSABLE_ENTITY,
                            Json(json!({"detail":errors})),
                        )
                            .into_response(),
                    }
                }
            })
        })
    })
    .await
}

fn issue(location: &str, field: &str, kind: &str, message: impl Into<String>) -> Value {
    json!({"loc":[location,field],"msg":message.into(),"type":kind})
}

fn bounded(
    raw: Option<&String>,
    name: &str,
    min: i64,
    max: Option<i64>,
    errors: &mut Vec<Value>,
) -> Option<i64> {
    let raw = raw?.trim();
    // Pydantic accepts integral decimals in query-string integer fields.
    let integer = raw
        .split_once('.')
        .filter(|(_, decimal)| !decimal.is_empty() && decimal.bytes().all(|byte| byte == b'0'))
        .map_or(raw, |(integer, _)| integer);
    let value = match integer.parse::<i64>() {
        Ok(value) => value,
        Err(error) => match error.kind() {
            std::num::IntErrorKind::PosOverflow => i64::MAX,
            std::num::IntErrorKind::NegOverflow => i64::MIN,
            _ => {
                errors.push(issue(
                    "query",
                    name,
                    "int_parsing",
                    "Input should be a valid integer, unable to parse string as an integer",
                ));
                return None;
            }
        },
    };
    if value < min {
        errors.push(issue(
            "query",
            name,
            "greater_than_equal",
            format!("Input should be greater than or equal to {min}"),
        ));
        return None;
    }
    if let Some(max) = max
        && value > max
    {
        errors.push(issue(
            "query",
            name,
            "less_than_equal",
            format!("Input should be less than or equal to {max}"),
        ));
        return None;
    }
    Some(value)
}
