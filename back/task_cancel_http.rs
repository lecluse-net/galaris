//! Browser-facing boundary for revisioned terminal Task cancellation.

use axum::{
    Router,
    body::to_bytes,
    extract::{Path, Request, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Json, Response},
    routing::post,
};
use galaris_authorize::role_privileges::lock_effective_privilege;
use galaris_database::{Error, PgPool};
use galaris_http::{ApplicationReads, AuthorizedRead, reject_method, secure_routes};
use galaris_task::{
    native_cancel::{self, Rejection},
    recent_read::uuid,
};
use galaris_user::access::AccessIdentity;
use serde_json::{Value, json};

const EDIT: &[&str] = &["TASK_EDIT"];

#[derive(Clone)]
struct Context {
    api: ApplicationReads,
    writer: PgPool,
}

pub fn router(api: ApplicationReads, writer: PgPool) -> Router {
    secure_routes(
        Router::new()
            .route(
                "/api/tasks/{task_id}/cancel",
                post(cancel).fallback(reject_method),
            )
            .with_state(Context { api, writer }),
    )
}

async fn cancel(
    State(context): State<Context>,
    Path(raw): Path<String>,
    request: Request,
) -> Response {
    let preliminary = match context.api.authorize(request.headers(), EDIT).await {
        Ok(identity) => identity,
        Err(denial) => return denial,
    };
    let Some(id) = uuid(&raw) else {
        return invalid(vec![issue(
            json!(["path", "task_id"]),
            "uuid_parsing",
            "Input should be a valid UUID",
        )]);
    };
    let (parts, body) = request.into_parts();
    let expected = match expected_revision(&parts.headers, body).await {
        Ok(revision) => revision,
        Err(denial) => return denial,
    };
    match apply(&context, &parts.headers, &preliminary, &id, expected).await {
        Ok(response) => response,
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

async fn apply(
    context: &Context,
    headers: &HeaderMap,
    preliminary: &AccessIdentity,
    id: &str,
    expected: i64,
) -> Result<Response, Error> {
    let mut tx = context.writer.begin().await?;
    let (user, role) = (preliminary.user_id, preliminary.role_id);
    let locked = lock_effective_privilege(&mut tx, user, role, EDIT[0]).await?;
    let identity = match context.api.authorize_on(&mut tx, headers, EDIT).await {
        Ok(identity) => identity,
        Err(denial) => return Ok(denial),
    };
    if !locked || &identity != preliminary {
        return Ok(detail(StatusCode::FORBIDDEN, "TASK_EDIT is required"));
    }
    let global = lock_effective_privilege(&mut tx, user, role, "AGENT_MANAGE_ALL").await?;
    let caller = AuthorizedRead {
        identity,
        codes: Vec::new(),
    };
    let reason = caller
        .message(&mut tx, "task_api.errors.cancelled_by_user")
        .await?;
    let conflict = caller
        .message(&mut tx, "task_api.errors.modified_concurrently")
        .await?
        .replace("${task_id}", id);
    let response = match native_cancel::cancel(&mut tx, user, global, id, expected, reason).await {
        Ok(result) => {
            tx.commit().await?;
            let body = Json(result.task);
            if result.pending_stop {
                ([("x-task-cancel-state", "pending")], body).into_response()
            } else {
                body.into_response()
            }
        }
        Err(Rejection::NotFound) => detail(
            StatusCode::NOT_FOUND,
            caller.message(&mut tx, "task_api.errors.not_found").await?,
        ),
        Err(Rejection::Revision(current)) => {
            let message = caller
                .message(&mut tx, "task_api.errors.revision_conflict")
                .await?
                .replace("${expected}", &expected.to_string())
                .replace("${current}", &current.to_string());
            detail(StatusCode::CONFLICT, &message)
        }
        Err(Rejection::InvalidPhase(phase)) => detail(
            StatusCode::CONFLICT,
            &format!("Transition 'cancel' is not allowed from phase '{phase}'."),
        ),
        Err(Rejection::Busy) => detail(
            StatusCode::CONFLICT,
            caller
                .message(&mut tx, "task_api.errors.action_running")
                .await?,
        ),
        Err(Rejection::Unsupported) => detail(
            StatusCode::NOT_IMPLEMENTED,
            "Native task cancellation cannot confirm this worker can stop its current execution.",
        ),
        Err(Rejection::Database(error))
            if error
                .as_database_error()
                .and_then(|error| error.code())
                .is_some_and(|code| matches!(code.as_ref(), "55P03" | "40P01" | "40001")) =>
        {
            detail(StatusCode::CONFLICT, &conflict)
        }
        Err(Rejection::Database(error)) => return Err(error),
    };
    Ok(response)
}

pub(crate) async fn expected_revision(
    headers: &HeaderMap,
    body: axum::body::Body,
) -> Result<i64, Response> {
    revision_command(headers, body, integer, |value| *value >= 1).await
}

/// Retry reports an out-of-PG-range integer as a revision conflict. Keep its
/// exact decimal digits for the conflict message without narrowing the input.
pub(crate) async fn retry_revision(
    headers: &HeaderMap,
    body: axum::body::Body,
) -> Result<String, Response> {
    revision_command(headers, body, retry_integer, |value| {
        value != "0" && !value.starts_with('-')
    })
    .await
}

async fn revision_command<T>(
    headers: &HeaderMap,
    body: axum::body::Body,
    parse: impl FnOnce(&Value) -> Option<T>,
    positive: impl FnOnce(&T) -> bool,
) -> Result<T, Response> {
    let body = to_bytes(body, 64 * 1024)
        .await
        .map_err(|_| detail(StatusCode::PAYLOAD_TOO_LARGE, "Request body is too large"))?;
    let missing = || invalid(vec![issue(json!(["body"]), "missing", "Field required")]);
    let model_error = || {
        invalid(vec![issue(
            json!(["body"]),
            "model_attributes_type",
            "Input should be a valid dictionary or object to extract fields from",
        )])
    };
    if body.is_empty() {
        return Err(missing());
    }
    let non_json = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .map(|value| value.trim().to_ascii_lowercase())
        .is_some_and(|kind| !(kind == "application/json" || kind.ends_with("+json")));
    if non_json {
        return Err(model_error());
    }
    let body: Value = serde_json::from_slice(&body).map_err(|error| {
        invalid(vec![issue(
            json!(["body", error.column().saturating_sub(1)]),
            "json_invalid",
            "JSON decode error",
        )])
    })?;
    if body.is_null() {
        return Err(missing());
    }
    let object = body.as_object().ok_or_else(model_error)?;
    let loc = json!(["body", "expected_revision"]);
    let mut issues = Vec::new();
    let revision = match object.get("expected_revision") {
        None => {
            issues.push(issue(loc, "missing", "Field required"));
            None
        }
        Some(value) => match parse(value) {
            Some(revision) if positive(&revision) => Some(revision),
            Some(_) => {
                issues.push(issue(
                    loc,
                    "greater_than_equal",
                    "Input should be greater than or equal to 1",
                ));
                None
            }
            None => {
                let (kind, message) = if value.is_string() {
                    (
                        "int_parsing",
                        "Input should be a valid integer, unable to parse string as an integer",
                    )
                } else if value.is_number() {
                    (
                        "int_from_float",
                        "Input should be a valid integer, got a number with a fractional part",
                    )
                } else {
                    ("int_type", "Input should be a valid integer")
                };
                issues.push(issue(loc, kind, message));
                None
            }
        },
    };
    issues.extend(
        object
            .keys()
            .filter(|key| key.as_str() != "expected_revision")
            .map(|key| {
                issue(
                    json!(["body", key]),
                    "extra_forbidden",
                    "Extra inputs are not permitted",
                )
            }),
    );
    match revision {
        Some(revision) if issues.is_empty() => Ok(revision),
        _ => Err(invalid(issues)),
    }
}

fn retry_integer(value: &Value) -> Option<String> {
    if let Some(small) = integer(value) {
        return Some(small.to_string());
    }
    let number: String;
    let text = if let Some(text) = value.as_str() {
        text.trim()
    } else {
        number = value.as_number()?.to_string();
        number.as_str()
    };
    let (negative, text) = if let Some(rest) = text.strip_prefix('-') {
        (true, rest)
    } else {
        (false, text.strip_prefix('+').unwrap_or(text))
    };
    let text = match text.split_once('.') {
        Some((digits, fractional))
            if value.is_string()
                && !fractional.is_empty()
                && fractional.bytes().all(|byte| byte == b'0') =>
        {
            digits
        }
        Some(_) => return None,
        None => text,
    };
    let bytes = text.as_bytes();
    if bytes.is_empty()
        || bytes.len() > 4300
        || bytes.iter().enumerate().any(|(index, ch)| {
            !(ch.is_ascii_digit()
                || (*ch == b'_'
                    && value.is_string()
                    && index > 0
                    && bytes[index - 1].is_ascii_digit()
                    && bytes.get(index + 1).is_some_and(u8::is_ascii_digit)))
        })
    {
        return None;
    }
    let cleaned = text.replace('_', "");
    let digits = cleaned.trim_start_matches('0');
    Some(if digits.is_empty() {
        "0".into()
    } else if negative {
        format!("-{digits}")
    } else {
        digits.into()
    })
}

fn integer(value: &Value) -> Option<i64> {
    if let Some(text) = value.as_str() {
        let text = text.trim();
        return text
            .split_once('.')
            .filter(|(_, suffix)| !suffix.is_empty() && suffix.bytes().all(|digit| digit == b'0'))
            .map_or(text, |(integer, _)| integer)
            .parse()
            .ok();
    }
    value
        .as_i64()
        .or_else(|| value.as_bool().map(i64::from))
        .or_else(|| {
            value
                .is_f64()
                .then(|| value.as_f64())
                .flatten()
                .filter(|number| {
                    number.fract() == 0.0 && *number >= i64::MIN as f64 && *number < i64::MAX as f64
                })
                .map(|number| number as i64)
        })
}

fn issue(loc: Value, kind: &str, message: &str) -> Value {
    json!({"loc": loc, "type": kind, "msg": message})
}

fn invalid(issues: Vec<Value>) -> Response {
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        Json(json!({"detail": issues})),
    )
        .into_response()
}

fn detail(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"detail": message}))).into_response()
}
