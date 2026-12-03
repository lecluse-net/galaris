//! Standalone transport for the Task's existing manual recovery admission.

use axum::{
    Router,
    body::to_bytes,
    extract::{Path, Request, State},
    http::{StatusCode, header},
    response::{IntoResponse, Json, Response},
    routing::post,
};
use galaris_authorize::role_privileges::lock_effective_privilege;
use galaris_database::{Error, PgPool};
use galaris_http::{ApplicationReads, AuthorizedRead, reject_method, secure_routes};
use galaris_task::{
    native_call_recovery::{self, Command, Outcome},
    recent_read::uuid,
};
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
                "/api/tasks/{task_id}/recover-call",
                post(recover).fallback(reject_method),
            )
            .with_state(Context { api, writer }),
    )
}

async fn recover(
    State(context): State<Context>,
    Path(raw_task): Path<String>,
    req: Request,
) -> Response {
    let preliminary = match context.api.authorize(req.headers(), EDIT).await {
        Ok(identity) => identity,
        Err(denial) => return denial,
    };
    let Some(task) = uuid(&raw_task) else {
        return invalid(vec![uuid_issue(
            "path",
            "task_id",
            &Value::String(raw_task),
        )]);
    };
    let (parts, body) = req.into_parts();
    let command = match read_command(&parts.headers, body).await {
        Ok(command) => command,
        Err(response) => return response,
    };

    let mut transaction = match context.writer.begin().await {
        Ok(transaction) => transaction,
        Err(error) => return database_error(error),
    };
    let (user, role) = (preliminary.user_id, preliminary.role_id);
    let locked = match lock_effective_privilege(&mut transaction, user, role, EDIT[0]).await {
        Ok(locked) => locked,
        Err(error) => return database_error(error),
    };
    // Logout takes the same account lock. Verify the browser family again
    // after waiting, so a revocation that just committed cannot admit a command.
    let identity = match context
        .api
        .authorize_on(&mut transaction, &parts.headers, EDIT)
        .await
    {
        Ok(identity) => identity,
        Err(denial) => return denial,
    };
    if !locked || identity != preliminary {
        return detail(StatusCode::FORBIDDEN, "TASK_EDIT is required");
    }
    let global =
        match lock_effective_privilege(&mut transaction, user, role, "AGENT_MANAGE_ALL").await {
            Ok(global) => global,
            Err(error) => return database_error(error),
        };

    let (status, key) =
        match native_call_recovery::request(&mut transaction, &identity, global, &task, command)
            .await
        {
            Ok(Outcome::Receipt(receipt)) => {
                return match transaction.commit().await {
                    Ok(()) => Json(receipt).into_response(),
                    Err(error) => database_error(error),
                };
            }
            Ok(Outcome::NotFound) => (StatusCode::NOT_FOUND, "task_api.errors.not_found"),
            Ok(Outcome::Unavailable) => (
                StatusCode::CONFLICT,
                "task_api.errors.call_recovery_unavailable",
            ),
            Ok(Outcome::Stale) => (StatusCode::CONFLICT, "task_api.errors.call_recovery_stale"),
            Err(error) => return database_error(error),
        };
    let caller = AuthorizedRead {
        identity,
        codes: Vec::new(),
    };
    match caller.message(&mut transaction, key).await {
        Ok(message) => detail(status, message),
        Err(error) => database_error(error),
    }
}

async fn read_command(
    headers: &axum::http::HeaderMap,
    body: axum::body::Body,
) -> Result<Command, Response> {
    let body = to_bytes(body, 64 * 1024)
        .await
        .map_err(|_| detail(StatusCode::PAYLOAD_TOO_LARGE, "Request body is too large"))?;
    if body.is_empty() {
        return Err(invalid(vec![issue(
            json!(["body"]),
            "missing",
            "Field required",
        )]));
    }
    let model_error = || {
        invalid(vec![issue(
            json!(["body"]),
            "model_attributes_type",
            "Input should be a valid dictionary or object to extract fields from",
        )])
    };
    let non_json = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .map(|value| value.trim().to_ascii_lowercase())
        .is_some_and(|kind| !(kind == "application/json" || kind.ends_with("+json")));
    if non_json {
        return Err(model_error());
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
        return Err(model_error());
    }
    let mut errors = Vec::new();
    let mut parse_uuid = |field| {
        value
            .get(field)
            .and_then(|input| {
                let parsed = input.as_str().and_then(uuid);
                if parsed.is_none() {
                    errors.push(uuid_issue("body", field, input));
                }
                parsed
            })
            .or_else(|| {
                if value.get(field).is_none() {
                    errors.push(issue(json!(["body", field]), "missing", "Field required"));
                }
                None
            })
    };
    let run_id = parse_uuid("run_id");
    let request_id = parse_uuid("request_id");
    let version = value.get("expected_control_version");
    let expected_control_version = version.and_then(int_value);
    let loc = json!(["body", "expected_control_version"]);
    match (version, expected_control_version) {
        (None, _) => errors.push(issue(loc, "missing", "Field required")),
        (Some(input), None) => {
            let (kind, msg) = if input.is_string() {
                (
                    "int_parsing",
                    "Input should be a valid integer, unable to parse string as an integer",
                )
            } else if input.is_number() {
                (
                    "int_from_float",
                    "Input should be a valid integer, got a number with a fractional part",
                )
            } else {
                ("int_type", "Input should be a valid integer")
            };
            errors.push(issue(loc, kind, msg));
        }
        (Some(_), Some(version)) if version < 0 => {
            errors.push(issue(
                loc,
                "greater_than_equal",
                "Input should be greater than or equal to 0",
            ));
        }
        _ => {}
    }
    match (run_id, request_id, expected_control_version) {
        (Some(run_id), Some(request_id), Some(expected_control_version)) if errors.is_empty() => {
            Ok(Command {
                run_id,
                request_id,
                expected_control_version,
            })
        }
        _ => Err(invalid(errors)),
    }
}

fn int_value(value: &Value) -> Option<i64> {
    if let Some(text) = value.as_str() {
        let text = text.trim();
        let suffix = text.split_once('.');
        let text = suffix
            .filter(|(_, tail)| !tail.is_empty() && tail.bytes().all(|digit| digit == b'0'))
            .map_or(text, |(integer, _)| integer);
        return text.parse().ok();
    }
    value
        .as_i64()
        .or_else(|| value.as_bool().map(i64::from))
        .or_else(|| {
            // Pydantic accepts integral JSON floats, but not fractional values.
            (value.is_f64())
                .then(|| value.as_f64())
                .flatten()
                .filter(|number| {
                    number.fract() == 0.0 && *number >= i64::MIN as f64 && *number < i64::MAX as f64
                })
                .map(|number| number as i64)
        })
}

fn uuid_issue(location: &str, field: &str, input: &Value) -> Value {
    let loc = json!([location, field]);
    if !input.is_string() {
        return issue(
            loc,
            "uuid_type",
            "UUID input should be a string, bytes or UUID object",
        );
    }
    issue(loc, "uuid_parsing", "Input should be a valid UUID")
}

fn issue(location: Value, kind: &str, message: &str) -> Value {
    json!({"type": kind, "loc": location, "msg": message})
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

fn database_error(error: Error) -> Response {
    eprintln!(
        "Task recovery admission failed: database error {}",
        error
            .as_database_error()
            .and_then(|error| error.code())
            .as_deref()
            .unwrap_or("unclassified")
    );
    detail(StatusCode::INTERNAL_SERVER_ERROR, "Internal server error")
}
