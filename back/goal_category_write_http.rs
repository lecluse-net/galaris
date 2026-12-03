//! Browser-facing writes for the private Goal category catalogue.

use axum::{
    Router,
    body::to_bytes,
    extract::{Path, Request, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Json, Response},
    routing::{get, put},
};
use galaris_authorize::role_privileges::lock_effective_privilege;
use galaris_database::{PgConnection, PgPool, query};
use galaris_goal::category_write::{self, Rejection};
use galaris_http::{ApplicationReads, AuthorizedRead, reject_method, secure_routes};
use galaris_user::access::lock_bound_credential;
use serde_json::{Value, json};

const EDIT: &[&str] = &["GOAL_EDIT"];
const READ: &[&str] = &["GOAL_ACCESS", "GOAL_EDIT"];
const BODY_LIMIT: usize = 2 * 1024 * 1024;
const CATEGORY_PATH: &str = "/api/goals/categories";
const ITEM_PATH: &str = "/api/goals/categories/{category_id}";

#[derive(Clone)]
struct Context {
    api: ApplicationReads,
    writer: PgPool,
}

pub fn router(api: ApplicationReads, writer: PgPool) -> Router {
    secure_routes(
        Router::new()
            .route(CATEGORY_PATH, get(list).post(create).fallback(reject_method))
            .route(ITEM_PATH, put(update).delete(remove).fallback(reject_method))
            .with_state(Context { api, writer }),
    )
}

enum Route {
    Create,
    Update(String),
    Delete(String),
}

enum Mutation {
    Create(String),
    Update(i64, String),
    Delete(i64),
}

async fn list(State(context): State<Context>, headers: HeaderMap) -> Response {
    context.api.authorized_response(&headers, READ, |db, caller| Box::pin(async move {
        Ok(Json(category_write::list(db, caller.identity.user_id).await?).into_response())
    })).await
}

async fn create(State(context): State<Context>, req: Request) -> Response {
    mutate(context, Route::Create, req).await
}

async fn update(State(context): State<Context>, Path(id): Path<String>, req: Request) -> Response {
    mutate(context, Route::Update(id), req).await
}

async fn remove(State(context): State<Context>, Path(id): Path<String>, req: Request) -> Response {
    mutate(context, Route::Delete(id), req).await
}

async fn mutate(context: Context, route: Route, req: Request) -> Response {
    let preliminary = match context.api.authorize(req.headers(), EDIT).await {
        Ok(identity) => identity,
        Err(denial) => return denial,
    };
    let (parts, body) = req.into_parts();
    let mutation = match route {
        Route::Delete(raw) => match category_id(&raw) {
            Ok(id) => Mutation::Delete(id),
            Err(error) => return invalid(vec![error]),
        },
        Route::Create | Route::Update(_) => {
            let bytes = match to_bytes(body, BODY_LIMIT).await {
                Ok(bytes) => bytes,
                Err(_) => return detail(StatusCode::PAYLOAD_TOO_LARGE, "Request body is too large"),
            };
            let body = match body_value(&parts.headers, &bytes) {
                Ok(value) => value,
                Err(error) => return invalid(vec![error]),
            };
            let target = match route {
                Route::Create => None,
                Route::Update(raw) => Some(category_id(&raw)),
                Route::Delete(_) => unreachable!(),
            };
            let label = label(&body);
            match (target, label) {
                (None, Ok(label)) => Mutation::Create(label),
                (Some(Ok(id)), Ok(label)) => Mutation::Update(id, label),
                (Some(Err(error)), Err(mut errors)) => {
                    errors.insert(0, error);
                    return invalid(errors);
                }
                (Some(Err(error)), _) => return invalid(vec![error]),
                (_, Err(errors)) => return invalid(errors),
            }
        }
    };

    let Ok(mut tx) = context.writer.begin().await else { return internal() };
    let actor = preliminary.user_id;
    let role = preliminary.role_id;
    let live = match lock_bound_credential(&mut tx, actor, preliminary.bound_credential()).await {
        Ok(live) => live,
        Err(_) => return internal(),
    };
    let granted = if live {
        match lock_effective_privilege(&mut tx, actor, role, EDIT[0]).await {
            Ok(granted) => granted,
            Err(_) => return internal(),
        }
    } else { false };
    // The preflight identity can be revoked while waiting on account or
    // grant locks. Re-evaluate the exact granted role on this transaction.
    let identity = match context.api.authorize_on(&mut tx, &parts.headers, EDIT).await {
        Ok(identity) => identity,
        Err(denial) => return denial,
    };
    if !live || !granted || identity.user_id != actor || identity.role_id != role
        || identity.bound_credential() != preliminary.bound_credential()
    {
        let caller = AuthorizedRead { identity, codes: Vec::new() };
        return match caller.message(&mut tx, "authorize_api.errors.assertion_denied").await {
            Ok(message) => detail(StatusCode::FORBIDDEN, message),
            Err(_) => internal(),
        };
    }

    let (response, affected) = match match mutation {
        Mutation::Create(label) => category_write::create(&mut tx, actor, &label).await
            .map(|row| ((StatusCode::CREATED, Json(row)).into_response(), Vec::new())),
        Mutation::Update(id, label) => category_write::update(&mut tx, actor, id, &label).await
            .map(|row| (Json(row).into_response(), Vec::new())),
        Mutation::Delete(id) => category_write::delete(&mut tx, actor, id).await
            .map(|goals| (StatusCode::NO_CONTENT.into_response(), goals)),
    } {
        Ok(result) => result,
        Err(Rejection::Missing) => return detail(StatusCode::NOT_FOUND, "Goal category not found"),
        Err(Rejection::Database(error)) => return database_error(error),
    };
    if let Err(error) = tx.commit().await {
        return database_error(error);
    }
    // The old Goal observer fails open after commit. Notify only live
    // Goals, not archived ones. The socket projector re-reads current
    // recipients and never includes the category in its payload.
    if !affected.is_empty() {
        publish(&context.writer, affected).await;
    }
    response
}

async fn publish(pool: &PgPool, goals: Vec<String>) {
    let Ok(mut db) = pool.acquire().await else {
        eprintln!("Could not acquire native Goal observation connection");
        return;
    };
    for goal in goals {
        match category_write::live_for_observers(&mut db, &goal).await {
            Ok(true) => {}
            Ok(false) => continue,
            Err(error) => {
                observation_error("goal", &error);
                continue;
            }
        }
        if let Err(error) = galaris_memory::goal_change_jobs::enqueue_goal_update(&mut db, &goal).await {
            observation_error("memory", &error);
        }
        if let Err(error) = query("SELECT pg_catalog.pg_notify('galaris_goal_forced_task', $1)")
            .bind(&goal).execute(&mut *db).await
        {
            observation_error("socket", &error);
        }
    }
}

fn observation_error(stage: &'static str, error: &galaris_database::Error) {
    let code = error.as_database_error().and_then(|error| error.code());
    eprintln!("Native Goal category {stage} observation failed ({})", code.as_deref().unwrap_or("unknown"));
}

fn database_error(error: galaris_database::Error) -> Response {
    observation_error("database", &error);
    internal()
}

fn category_id(raw: &str) -> Result<i64, Value> {
    // Use the same Starlette/Pydantic scalar spelling as the existing Goal
    // list; no optimistic revision or positive-ID requirement is added.
    fn integer(raw: &str) -> Option<i64> {
        let raw = raw.trim();
        let number = match raw.split_once('.') {
            Some((head, fractional)) if !fractional.is_empty() && fractional.bytes().all(|c| c == b'0') => head,
            Some(_) => return None,
            None => raw,
        };
        let bytes = number.as_bytes();
        if bytes.iter().enumerate().any(|(i, c)| *c == b'_' &&
            (i == 0 || !bytes[i - 1].is_ascii_digit() || !bytes.get(i + 1).is_some_and(u8::is_ascii_digit)))
        {
            return None;
        }
        number.replace('_', "").parse().or_else(|error: std::num::ParseIntError| match error.kind() {
            std::num::IntErrorKind::PosOverflow => Ok(i64::MAX),
            std::num::IntErrorKind::NegOverflow => Ok(i64::MIN),
            _ => Err(error),
        }).ok()
    }
    integer(raw).ok_or_else(|| issue(
        json!(["path", "category_id"]), "int_parsing",
        "Input should be a valid integer, unable to parse string as an integer", Some(&json!(raw)),
    ))
}

fn body_value(headers: &HeaderMap, bytes: &[u8]) -> Result<Value, Value> {
    if bytes.is_empty() { return Ok(Value::Null); }
    let content_type = headers.get(header::CONTENT_TYPE).and_then(|value| value.to_str().ok());
    if content_type.is_some_and(|value| {
        let essence = value.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
        !essence.strip_prefix("application/").is_some_and(|kind| kind == "json" || kind.ends_with("+json"))
    }) {
        return Err(issue(json!(["body"]), "model_attributes_type",
            "Input should be a valid dictionary or object to extract fields from", None));
    }
    serde_json::from_slice(bytes).map_err(|error| {
        let prefix: usize = bytes.split_inclusive(|&byte| byte == b'\n')
            .take(error.line().saturating_sub(1)).map(<[u8]>::len).sum();
        let point = if error.is_eof() { bytes.len() } else { prefix + error.column().saturating_sub(1) };
        let offset = String::from_utf8_lossy(&bytes[..point.min(bytes.len())]).chars().count();
        issue(json!(["body", offset]), "json_invalid", "JSON decode error", None)
    })
}

fn label(body: &Value) -> Result<String, Vec<Value>> {
    let Some(fields) = body.as_object() else {
        return Err(vec![if body.is_null() {
            issue(json!(["body"]), "missing", "Field required", None)
        } else {
            issue(json!(["body"]), "model_attributes_type",
                "Input should be a valid dictionary or object to extract fields from", Some(body))
        }]);
    };
    let mut errors = Vec::new();
    let label = match fields.get("label") {
        None => {
            errors.push(issue(json!(["body", "label"]), "missing", "Field required", Some(body)));
            None
        }
        Some(raw) => match raw.as_str().map(str::trim) {
            Some("") => {
                errors.push(issue(json!(["body", "label"]), "string_too_short",
                    "String should have at least 1 character", Some(raw)));
                None
            }
            Some(value) if value.chars().count() > 200 => {
                errors.push(issue(json!(["body", "label"]), "string_too_long",
                    "String should have at most 200 characters", Some(raw)));
                None
            }
            Some(value) => Some(value),
            None => {
                errors.push(issue(json!(["body", "label"]), "string_type",
                    "Input should be a valid string", Some(raw)));
                None
            }
        },
    };
    for (field, submitted) in fields.iter().filter(|(field, _)| field.as_str() != "label") {
        errors.push(issue(json!(["body", field]), "extra_forbidden", "Extra inputs are not permitted", Some(submitted)));
    }
    if errors.is_empty() { Ok(label.unwrap_or_default().to_owned()) } else { Err(errors) }
}

fn issue(location: Value, kind: &str, message: &str, input: Option<&Value>) -> Value {
    fn strings<'a>(input: &'a Value, found: &mut Vec<&'a str>) {
        match input {
            Value::String(value) if !value.is_empty() => found.push(value),
            Value::Object(object) => object.values().for_each(|value| strings(value, found)),
            Value::Array(values) => values.iter().for_each(|value| strings(value, found)),
            _ => (),
        }
    }
    let mut values = Vec::new();
    if let Some(input) = input { strings(input, &mut values); }
    values.sort_unstable_by_key(|value| std::cmp::Reverse(value.chars().count()));
    values.dedup();
    let mut message = message.to_owned();
    for value in values { message = message.replace(value, "<redacted>"); }
    json!({"loc": location, "type": kind, "msg": message})
}

fn invalid(issues: Vec<Value>) -> Response {
    (StatusCode::UNPROCESSABLE_ENTITY, Json(json!({"detail":issues}))).into_response()
}

fn detail(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"detail":message}))).into_response()
}

fn internal() -> Response {
    (StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error").into_response()
}
