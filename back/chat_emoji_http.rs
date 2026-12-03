//! Native Chat picker history routes. The authenticated human owns every row.

use axum::{
    Router,
    body::to_bytes,
    extract::{Request, State},
    http::{HeaderMap, StatusCode, header::CONTENT_TYPE},
    response::{IntoResponse, Json, Response},
    routing::{get, post},
};
use galaris_authorize::role_privileges::lock_effective_privilege;
use galaris_chat::{
    standalone_emoji_usage::{self as usage, Emoji, MAX_EMOJI_LENGTH},
    standalone_room_read::READ_PRIVILEGES,
};
use galaris_database::PgPool;
use galaris_http::{ApplicationReads, reject_method, secure_routes};
use galaris_user::access::lock_bound_credential;
use serde_json::{Value, json};

#[derive(Clone)]
struct Context {
    api: ApplicationReads,
    writer: PgPool,
}

pub fn router(reader: PgPool, writer: PgPool) -> Router {
    secure_routes(Router::new()
        .route("/api/chat/emojis/frequent", get(frequent).head(reject_method).fallback(reject_method))
        .route("/api/chat/emojis/usage", post(record).fallback(reject_method))
        .with_state(Context { api: ApplicationReads::new(reader), writer }))
}

async fn frequent(State(context): State<Context>, headers: HeaderMap) -> Response {
    context.api.authorized_response(&headers, READ_PRIVILEGES, |connection, caller| {
        Box::pin(async move {
            Ok(Json(usage::frequent(connection, caller.identity.user_id).await?).into_response())
        })
    }).await
}

async fn record(State(context): State<Context>, request: Request) -> Response {
    let first = match context.api.authorize(request.headers(), READ_PRIVILEGES).await {
        Ok(caller) => caller,
        Err(response) => return response,
    };
    let (parts, body) = request.into_parts();
    let Ok(body) = to_bytes(body, 2 * 1024 * 1024).await else {
        return detail(StatusCode::PAYLOAD_TOO_LARGE, "Request body is too large");
    };
    let media = parts.headers.get(CONTENT_TYPE).and_then(|value| value.to_str().ok());
    let input = match parse_emoji(&body, media) {
        Ok(input) => input,
        Err(response) => return response,
    };
    let Some(emoji) = Emoji::parse(&input) else {
        return detail(StatusCode::UNPROCESSABLE_ENTITY, "Invalid emoji.");
    };

    let Ok(mut tx) = context.writer.begin().await else { return internal() };
    let user = first.user_id;
    let role = first.role_id;
    let credential = first.bound_credential();
    let granted = match lock_bound_credential(&mut tx, user, credential).await {
        Ok(true) => match lock_effective_privilege(&mut tx, user, role, READ_PRIVILEGES[0]).await {
            Ok(grant) => grant,
            Err(_) => return internal(),
        },
        Ok(false) => false,
        Err(_) => return internal(),
    };
    let live = match context.api.authorize_context_on(&mut tx, &parts.headers, READ_PRIVILEGES).await {
        Ok(caller) => caller,
        Err(response) => return response,
    };
    if !granted || live.identity.user_id != user || live.identity.role_id != role
        || live.identity.bound_credential() != credential
    {
        return match live.message(&mut tx, "authorize_api.errors.assertion_denied").await {
            Ok(message) => detail(StatusCode::FORBIDDEN, message),
            Err(_) => internal(),
        };
    }
    let Ok(options) = usage::record(&mut tx, user, emoji).await else { return internal() };
    if tx.commit().await.is_err() { return internal() }
    Json(options).into_response()
}

fn parse_emoji(body: &[u8], content_type: Option<&str>) -> Result<String, Response> {
    let json_media = content_type.is_none_or(|value| {
        let media = value.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
        media == "application/json" || media.starts_with("application/") && media.ends_with("+json")
    });
    let payload = if body.is_empty() {
        Value::Null
    } else if json_media {
        serde_json::from_slice::<Value>(body).map_err(|error| {
            let offset = body.split(|byte| *byte == b'\n').take(error.line().saturating_sub(1))
                .map(|line| line.len() + 1).sum::<usize>() + error.column().saturating_sub(1);
            invalid(vec![issue(json!(["body", offset]), "json_invalid", "JSON decode error")])
        })?
    } else {
        Value::Bool(false)
    };
    let mut fields = match payload {
        Value::Object(object) => object,
        Value::Null => return Err(invalid(vec![issue(json!(["body"]), "missing", "Field required")])),
        _ => return Err(invalid(vec![issue(json!(["body"]), "model_attributes_type",
            "Input should be a valid dictionary or object to extract fields from")])),
    };
    let mut issues = Vec::new();
    let emoji = match fields.remove("emoji") {
        Some(Value::String(value)) if value.is_empty() => {
            issues.push(issue(json!(["body", "emoji"]), "string_too_short", "String should have at least 1 character"));
            None
        }
        Some(Value::String(value)) if value.chars().count() > MAX_EMOJI_LENGTH => {
            issues.push(issue(json!(["body", "emoji"]), "string_too_long", "String should have at most 64 characters"));
            None
        }
        Some(Value::String(value)) => Some(value),
        Some(_) => {
            issues.push(issue(json!(["body", "emoji"]), "string_type", "Input should be a valid string"));
            None
        }
        None => {
            issues.push(issue(json!(["body", "emoji"]), "missing", "Field required"));
            None
        }
    };
    for field in fields.keys() {
        issues.push(issue(json!(["body", field]), "extra_forbidden", "Extra inputs are not permitted"));
    }
    if issues.is_empty() {
        Ok(emoji.expect("validated required string"))
    } else {
        Err(invalid(issues))
    }
}

fn issue(location: Value, kind: &str, msg: &str) -> Value {
    json!({"loc": location, "type": kind, "msg": msg})
}

fn invalid(issues: Vec<Value>) -> Response {
    (StatusCode::UNPROCESSABLE_ENTITY, Json(json!({"detail": issues}))).into_response()
}

fn detail(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"detail": message}))).into_response()
}

fn internal() -> Response {
    detail(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error")
}
