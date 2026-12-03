//! Standalone endpoint for acknowledging a personal text room's journal.

use axum::{
    Router,
    body::to_bytes,
    extract::{Path, Request, State},
    http::{StatusCode, header::CONTENT_TYPE},
    response::{IntoResponse, Json, Response},
    routing::post,
};
use galaris_authorize::role_privileges::lock_effective_privilege;
use galaris_chat::standalone_room_read::{self as chat, Caller};
use galaris_database::{Error, PgConnection, PgPool};
use galaris_http::{ApplicationReads, AuthorizedRead, query_fields, reject_method, secure_routes};
use galaris_messenger::room_read_marker::{self, Marker};
use galaris_user::access::lock_bound_credential;
use serde_json::{Value, json};

#[derive(Clone)]
struct Context {
    api: ApplicationReads,
    writer: PgPool,
}

pub fn router(api: ApplicationReads, writer: PgPool) -> Router {
    secure_routes(
        Router::new()
            .route(
                "/api/chat/rooms/{room_id}/read",
                post(mark).fallback(reject_method),
            )
            .with_state(Context { api, writer }),
    )
}

async fn mark(State(ctx): State<Context>, Path(raw): Path<String>, req: Request) -> Response {
    let preliminary = match ctx
        .api
        .authorize(req.headers(), chat::READ_PRIVILEGES)
        .await
    {
        Ok(identity) => identity,
        Err(response) => return response,
    };
    let (parts, body) = req.into_parts();
    let Ok(body) = to_bytes(body, 2 * 1024 * 1024).await else {
        return detail(StatusCode::PAYLOAD_TOO_LARGE, "Request body is too large");
    };
    let (room, message) = match parse(
        &raw,
        &body,
        parts
            .headers
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
    ) {
        Ok(input) => input,
        Err(issues) => {
            return (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(json!({"detail": issues})),
            )
                .into_response();
        }
    };
    let fields = query_fields(parts.uri.query());
    let delegated = claimed_agent(fields.get("agent_id").map(String::as_str));
    let Ok(mut tx) = ctx.writer.begin().await else {
        return internal();
    };
    let user = preliminary.user_id;
    let role = preliminary.role_id;
    let live = match lock_bound_credential(&mut tx, user, preliminary.bound_credential()).await {
        Ok(live) => live,
        Err(error) => return storage_error(error),
    };
    let granted = if live {
        match lock_effective_privilege(&mut tx, user, role, chat::READ_PRIVILEGES[0]).await {
            Ok(granted) => granted,
            Err(error) => return storage_error(error),
        }
    } else {
        false
    };
    let mut verified = match ctx
        .api
        .authorize_context_on(&mut tx, &parts.headers, chat::READ_PRIVILEGES)
        .await
    {
        Ok(verified) => verified,
        Err(response) => return response,
    };
    if !granted
        || verified.identity.user_id != user
        || verified.identity.role_id != role
        || verified.identity.bound_credential() != preliminary.bound_credential()
    {
        return denied(&mut tx, &verified).await;
    }
    let Ok(agent) = delegated else {
        return denied(&mut tx, &verified).await;
    };
    if agent.is_some() {
        match lock_effective_privilege(&mut tx, user, role, "CHAT_IMPERSONATE").await {
            Ok(true) => {}
            Ok(false) => return denied(&mut tx, &verified).await,
            Err(error) => return storage_error(error),
        }
        if verified.codes.iter().any(|code| code == "AGENT_MANAGE_ALL") {
            match lock_effective_privilege(&mut tx, user, role, "AGENT_MANAGE_ALL").await {
                Ok(true) => {}
                Ok(false) => verified.codes.retain(|code| code != "AGENT_MANAGE_ALL"),
                Err(error) => return storage_error(error),
            }
        }
    }
    let caller = Caller {
        user,
        codes: &verified.codes,
    };
    match chat::can_read_room(&mut tx, caller, &room, agent).await {
        Ok(true) => {}
        Ok(false) => return denied(&mut tx, &verified).await,
        Err(error) => return storage_error(error),
    }
    // Impersonation can authorize reading the target room through another
    // persona. It must not move that persona's cursor on the human's behalf.
    match room_read_marker::mark(&mut tx, user, &room, message.as_deref()).await {
        Ok(Marker::Marked) => match tx.commit().await {
            Ok(()) => Json(json!({"ok": true})).into_response(),
            Err(error) => storage_error(error),
        },
        Ok(Marker::NotFound) => detail(StatusCode::NOT_FOUND, "Resource not found."),
        Ok(Marker::BridgeRequired) => detail(
            StatusCode::NOT_IMPLEMENTED,
            "This read marker requires its Messenger bridge.",
        ),
        Err(error) => storage_error(error),
    }
}

async fn denied(db: &mut PgConnection, caller: &AuthorizedRead) -> Response {
    match caller
        .message(db, "authorize_api.errors.assertion_denied")
        .await
    {
        Ok(message) => detail(StatusCode::FORBIDDEN, message),
        Err(_) => internal(),
    }
}

fn detail(status: StatusCode, text: &str) -> Response {
    (status, Json(json!({"detail": text}))).into_response()
}

fn internal() -> Response {
    detail(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error")
}

fn storage_error(error: Error) -> Response {
    if error
        .as_database_error()
        .and_then(|error| error.code())
        .as_deref()
        == Some("55P03")
    {
        detail(
            StatusCode::CONFLICT,
            "The room membership is changing. Retry this read marker.",
        )
    } else {
        internal()
    }
}

fn claimed_agent(raw: Option<&str>) -> Result<Option<i32>, ()> {
    let value = raw.unwrap_or_default().trim();
    let value = value.strip_prefix('+').unwrap_or(value);
    // The existing assertion ignores malformed and nonpositive values, but
    // an arbitrarily large positive ID is still an attempted impersonation.
    let groups = value.split('_');
    if groups
        .clone()
        .any(|group| group.is_empty() || !group.bytes().all(|byte| byte.is_ascii_digit()))
    {
        return Ok(None);
    }
    let digits = groups.collect::<String>();
    let digits = digits.trim_start_matches('0');
    if digits.is_empty() {
        Ok(None)
    } else {
        digits.parse().map(Some).map_err(|_| ())
    }
}

fn parse(
    raw: &str,
    body: &[u8],
    content_type: Option<&str>,
) -> Result<(String, Option<String>), Vec<Value>> {
    let media = content_type.map(|value| value.split(';').next().unwrap_or_default().trim());
    let is_json = media.is_none_or(|value| {
        let value = value.to_ascii_lowercase();
        value == "application/json" || value.starts_with("application/") && value.ends_with("+json")
    });
    let parsed = if body.is_empty() {
        Value::Null
    } else if is_json {
        serde_json::from_slice::<Value>(body).map_err(|error| {
            let offset = body
                .split(|byte| *byte == b'\n')
                .take(error.line().saturating_sub(1))
                .map(|line| line.len() + 1)
                .sum::<usize>()
                + error.column().saturating_sub(1);
            vec![issue(
                json!(["body", offset]),
                "json_invalid",
                "JSON decode error",
            )]
        })?
    } else {
        Value::Bool(false)
    };
    let mut issues = Vec::new();
    let room = uuid(raw).unwrap_or_else(|| {
        issues.push(issue(
            json!(["path", "room_id"]),
            "uuid_parsing",
            "Input should be a valid UUID",
        ));
        String::new()
    });
    let message = match parsed {
        Value::Null => {
            issues.push(issue(json!(["body"]), "missing", "Field required"));
            None
        }
        Value::Object(object) => match object.get("message_id") {
            None | Some(Value::Null) => None,
            Some(Value::String(value)) => match uuid(value) {
                Some(id) => Some(id),
                None => {
                    issues.push(issue(
                        json!(["body", "message_id"]),
                        "uuid_parsing",
                        "Input should be a valid UUID",
                    ));
                    None
                }
            },
            Some(_) => {
                issues.push(issue(
                    json!(["body", "message_id"]),
                    "uuid_type",
                    "UUID input should be a string, bytes or UUID object",
                ));
                None
            }
        },
        _ => {
            issues.push(issue(
                json!(["body"]),
                "model_attributes_type",
                "Input should be a valid dictionary or object to extract fields from",
            ));
            None
        }
    };
    if issues.is_empty() {
        Ok((room, message))
    } else {
        Err(issues)
    }
}

fn issue(location: Value, kind: &str, message: &str) -> Value {
    json!({"loc": location, "type": kind, "msg": message})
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
