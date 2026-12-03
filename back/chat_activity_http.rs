//! Standalone browser projection of a text room's durable Conversation activity.

use std::collections::BTreeMap;

use axum::{
    Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Json, Response},
    routing::get,
};
use galaris_chat::standalone_room_read::{self as chat, Caller, ReadFault};
use galaris_conversation::activity_read;
use galaris_database::PgPool;
use galaris_http::{ApplicationReads, query_fields, reject_method, secure_routes};
use serde_json::{Value, json};

pub fn router(reader: PgPool) -> Router {
    secure_routes(
        Router::new()
            .route(
                "/api/chat/rooms/{room_id}/activity",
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
    api.authorized_response(&headers, chat::READ_PRIVILEGES, move |db, verified| {
        Box::pin(async move {
            let query = match parse(&raw, query_fields(uri.query())) {
                Ok(query) => query,
                Err(errors) => {
                    return Ok((
                        StatusCode::UNPROCESSABLE_ENTITY,
                        Json(json!({"detail": errors})),
                    )
                        .into_response());
                }
            };
            let caller = Caller {
                user: verified.identity.user_id,
                codes: &verified.codes,
            };
            let agent = query.agent.map(i32::try_from).transpose();
            let access = match agent {
                Ok(agent) => chat::internal_room_access(db, caller, &query.room, agent).await?,
                Err(_) => Err(ReadFault::Denied),
            };
            if let Err(fault) = access {
                let (status, message) = match fault {
                    ReadFault::Denied => (
                        StatusCode::FORBIDDEN,
                        verified
                            .message(db, "authorize_api.errors.assertion_denied")
                            .await?,
                    ),
                    ReadFault::DocumentDenied => (StatusCode::FORBIDDEN, "Document access denied."),
                    ReadFault::Unsupported(message) => (StatusCode::NOT_IMPLEMENTED, message),
                };
                return Ok((status, Json(json!({"detail": message}))).into_response());
            }
            let page = activity_read::read(db, &query.room, query.page, query.page_size).await?;
            Ok(Json(page).into_response())
        })
    })
    .await
}

struct Query {
    room: String,
    agent: Option<i64>,
    page: i64,
    page_size: i64,
}

fn parse(raw_room: &str, fields: BTreeMap<String, String>) -> Result<Query, Vec<Value>> {
    let mut errors = Vec::new();
    let room = uuid(raw_room);
    if room.is_none() {
        errors.push(issue(
            "path",
            "room_id",
            "uuid_parsing",
            "Input should be a valid UUID",
            raw_room,
        ));
    }
    let agent = bound(&fields, "agent_id", None, &mut errors);
    let page = bound(&fields, "page", None, &mut errors).unwrap_or(1);
    let page_size = bound(&fields, "page_size", Some(500), &mut errors).unwrap_or(50);
    if !errors.is_empty() {
        return Err(errors);
    }
    Ok(Query {
        room: room.unwrap_or_default(),
        agent,
        page,
        page_size,
    })
}

fn issue(location: &str, field: &str, kind: &str, message: &str, raw: &str) -> Value {
    // Same response envelope as core.api: no submitted input or validation
    // context, and no raw submitted substring echoed within the message.
    let safe = if raw.is_empty() {
        message.to_owned()
    } else {
        message.replace(raw, "<redacted>")
    };
    json!({"loc":[location,field],"msg":safe,"type":kind})
}

fn bound(
    fields: &BTreeMap<String, String>,
    field: &str,
    max: Option<i64>,
    errors: &mut Vec<Value>,
) -> Option<i64> {
    let raw = fields.get(field)?;
    let problem = match integer(raw) {
        None => (
            "int_parsing",
            "Input should be a valid integer, unable to parse string as an integer".to_owned(),
        ),
        Some(value) if value < 1 => (
            "greater_than_equal",
            "Input should be greater than or equal to 1".to_owned(),
        ),
        Some(value) => {
            if let Some(max) = max
                && value > max
            {
                (
                    "less_than_equal",
                    format!("Input should be less than or equal to {max}"),
                )
            } else {
                return Some(value);
            }
        }
    };
    errors.push(issue("query", field, problem.0, &problem.1, raw));
    None
}

fn integer(raw: &str) -> Option<i64> {
    let trimmed = raw.trim();
    let value = match trimmed.split_once('.') {
        Some((integer, decimal))
            if !decimal.is_empty() && decimal.bytes().all(|byte| byte == b'0') =>
        {
            integer
        }
        Some(_) => return None,
        None => trimmed,
    };
    let bytes = value.as_bytes();
    if bytes.iter().enumerate().any(|(index, byte)| {
        *byte == b'_'
            && (index == 0
                || !bytes[index - 1].is_ascii_digit()
                || !bytes.get(index + 1).is_some_and(u8::is_ascii_digit))
    }) {
        return None;
    }
    match value.replace('_', "").parse::<i64>() {
        Ok(value) => Some(value),
        Err(error) => match error.kind() {
            std::num::IntErrorKind::PosOverflow => Some(i64::MAX),
            std::num::IntErrorKind::NegOverflow => Some(i64::MIN),
            _ => None,
        },
    }
}

fn uuid(raw: &str) -> Option<String> {
    let value = raw
        .strip_prefix("urn:uuid:")
        .or_else(|| raw.strip_prefix('{')?.strip_suffix('}'))
        .unwrap_or(raw);
    if !matches!(value.len(), 32 | 36) {
        return None;
    }
    let mut id = String::with_capacity(36);
    for (index, byte) in value.bytes().enumerate() {
        if value.len() == 36 && matches!(index, 8 | 13 | 18 | 23) {
            if byte != b'-' {
                return None;
            }
            continue;
        }
        if !byte.is_ascii_hexdigit() {
            return None;
        }
        if matches!(id.len(), 8 | 13 | 18 | 23) {
            id.push('-');
        }
        id.push(char::from(byte.to_ascii_lowercase()));
    }
    Some(id)
}
