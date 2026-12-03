//! Browser-facing LLM profile catalogue and administration.

use axum::{
    Router,
    body::to_bytes,
    extract::{Path, Request, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Json, Response},
    routing::{get, post, put},
};
use galaris_authorize::role_privileges::lock_effective_privilege;
use galaris_database::{Error, PgConnection, PgPool};
use galaris_http::{ApplicationReads, AuthorizedRead, reject_method, secure_routes};
use galaris_llm::profile_administration::{self as profiles, Rejection};
use galaris_user::access::lock_bound_credential;
use serde_json::{Map, Value, json};

const READ: &[&str] = &["LLM_PROFILE_ACCESS", "LLM_PROFILE_EDIT"];
const EDIT: &[&str] = &["LLM_PROFILE_EDIT"];
const FIELD: &str = "default_fallback_profile_id";
const FALLBACK: &str = "default-fallback";
const BODY_LIMIT: usize = 2 * 1024 * 1024;
const INTEGER_TEXT: &str = "Input should be a valid integer, unable to parse string as an integer";
const OBJECT_TEXT: &str = "Input should be a valid dictionary or object to extract fields from";

#[derive(Clone)]
struct Context {
    api: ApplicationReads,
    writer: PgPool,
}

pub fn router(api: ApplicationReads, writer: PgPool) -> Router {
    secure_routes(
        Router::new()
            .route(
                "/api/llm-profiles",
                get(list).post(create).fallback(reject_method),
            )
            .route(
                "/api/llm-profiles/{profile_id}",
                get(get_profile)
                    .put(update)
                    .delete(remove)
                    .fallback(reject_method),
            )
            .route(
                "/api/llm-profiles/default-fallback",
                put(set_fallback).get(get_fallback_path),
            )
            .route(
                "/api/llm-profiles/{profile_id}/use",
                post(apply).fallback(reject_method),
            )
            .with_state(Context { api, writer }),
    )
}

async fn list(State(context): State<Context>, headers: HeaderMap) -> Response {
    context
        .api
        .authorized(&headers, READ, |db| Box::pin(profiles::list(db)))
        .await
}

async fn get_profile(
    State(context): State<Context>,
    Path(raw): Path<String>,
    headers: HeaderMap,
) -> Response {
    detail(context, raw, headers).await
}

async fn get_fallback_path(State(context): State<Context>, headers: HeaderMap) -> Response {
    // The historical GET route validates this literal as a profile ID.
    detail(context, FALLBACK.to_owned(), headers).await
}

async fn detail(context: Context, raw: String, headers: HeaderMap) -> Response {
    context
        .api
        .authorized_response(&headers, READ, move |db, caller| {
            Box::pin(async move {
                let Some(id) = integer(&raw) else {
                    return Ok(invalid(
                        json!(["path", "profile_id"]),
                        "int_parsing",
                        INTEGER_TEXT,
                    ));
                };
                match profiles::detail(db, id).await? {
                    Some(profile) => Ok(Json(profile).into_response()),
                    None => not_found(db, &caller, id).await,
                }
            })
        })
        .await
}

async fn set_fallback(State(context): State<Context>, request: Request) -> Response {
    mutate(context, Route::Fallback, request).await
}

async fn create(State(context): State<Context>, request: Request) -> Response {
    mutate(context, Route::Create, request).await
}

async fn update(
    State(context): State<Context>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    mutate(context, Route::Update(id), request).await
}

async fn remove(
    State(context): State<Context>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    mutate(context, Route::Delete(id), request).await
}

async fn apply(
    State(context): State<Context>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    mutate(context, Route::Apply(id), request).await
}

enum Route {
    Fallback,
    Create,
    Update(String),
    Delete(String),
    Apply(String),
}

enum Mutation {
    Fallback(Option<i32>),
    Create(String),
    Update(i64, profiles::Patch),
    Delete(i64),
    Apply(i64),
}

async fn mutate(context: Context, route: Route, request: Request) -> Response {
    let initial = match context.api.authorize(request.headers(), EDIT).await {
        Ok(identity) => identity,
        Err(denial) => return denial,
    };
    let (parts, body) = request.into_parts();
    let mutation = match route.parse(&parts.headers, body).await {
        Ok(mutation) => mutation,
        Err(denial) => return denial,
    };
    let Ok(mut tx) = context.writer.begin().await else {
        return internal();
    };
    let Ok(mut write) = profiles::lock_write(&mut tx).await else {
        return internal();
    };
    if matches!(&mutation, Mutation::Create(_)) && write.lock_code_allocator().await.is_err() {
        return internal();
    }

    // Never hold the account locks while waiting for an existing browser
    // writer. Recheck the bearer and its exact selected role after that wait.
    let bearer = match lock_bound_credential(
        write.transaction(),
        initial.user_id,
        initial.bound_credential(),
    )
    .await
    {
        Ok(live) => live,
        Err(_) => return internal(),
    };
    let grant = if bearer {
        match lock_effective_privilege(
            write.transaction(),
            initial.user_id,
            initial.role_id,
            EDIT[0],
        )
        .await
        {
            Ok(live) => live,
            Err(_) => return internal(),
        }
    } else {
        false
    };
    let caller = match context
        .api
        .authorize_context_on(write.transaction(), &parts.headers, EDIT)
        .await
    {
        Ok(caller) => caller,
        Err(denial) => return denial,
    };
    if !bearer || !grant || caller.identity != initial {
        return match caller
            .message(write.transaction(), "authorize_api.errors.assertion_denied")
            .await
        {
            Ok(message) => status(StatusCode::FORBIDDEN, message),
            Err(_) => internal(),
        };
    }

    let (response, reconcile_embedding) = match match mutation {
        Mutation::Fallback(selection) => write
            .set_fallback(selection)
            .await
            .map(|()| (Json(json!({FIELD: selection})).into_response(), false)),
        Mutation::Create(label) => write
            .create(label)
            .await
            .map(|row| ((StatusCode::CREATED, Json(row)).into_response(), false)),
        Mutation::Update(id, patch) => write.update(id, patch).await.map(|outcome| {
            (
                Json(outcome.value).into_response(),
                outcome.reconcile_embedding,
            )
        }),
        Mutation::Delete(id) => write.delete(id).await.map(|outcome| {
            (
                StatusCode::NO_CONTENT.into_response(),
                outcome.reconcile_embedding,
            )
        }),
        Mutation::Apply(id) => write.apply(id).await.map(|outcome| {
            let id = outcome.value;
            (
                Json(json!({"profile_id":id,"current_profile_id":id})).into_response(),
                outcome.reconcile_embedding,
            )
        }),
    } {
        Ok(result) => result,
        Err(error) => return rejected(write.transaction(), &caller, error).await,
    };
    if reconcile_embedding
        && let Err(error) = galaris_memory::enqueue_embedding_reconciliation(&mut tx).await
    {
        return database_error(&error);
    }
    if let Err(error) = tx.commit().await {
        return database_error(&error);
    }
    response
}

async fn rejected(db: &mut PgConnection, caller: &AuthorizedRead, error: Rejection) -> Response {
    let (code, key, replacements) = match error {
        Rejection::Missing(id) => {
            return not_found(db, caller, id)
                .await
                .unwrap_or_else(|_| internal());
        }
        Rejection::LastRemaining => (
            StatusCode::CONFLICT,
            "llm_api.errors.last_profile_delete_forbidden",
            Vec::new(),
        ),
        Rejection::DuplicateLabel(label) => (
            StatusCode::BAD_REQUEST,
            "llm_api.errors.profile_label_in_use",
            vec![("${label}", label)],
        ),
        Rejection::InvalidModel { field, id } => (
            StatusCode::BAD_REQUEST,
            "llm_api.errors.profile_value_invalid",
            vec![
                ("${parameter}", field.to_owned()),
                ("${value}", id.to_string()),
            ],
        ),
        Rejection::MissingParameter => return internal(),
        Rejection::Database(error) => return database_error(&error),
    };
    let Ok(template) = caller.message(db, key).await else {
        return internal();
    };
    let message = replacements
        .into_iter()
        .fold(template.to_owned(), |message, (key, value)| {
            message.replace(key, &value)
        });
    status(code, message)
}

async fn not_found(
    db: &mut PgConnection,
    caller: &AuthorizedRead,
    id: i64,
) -> Result<Response, Error> {
    let message = caller
        .message(db, "llm_api.errors.profile_not_found")
        .await?;
    Ok(status(
        StatusCode::NOT_FOUND,
        message.replace("${profile_id}", &id.to_string()),
    ))
}

impl Route {
    async fn parse(
        self,
        headers: &HeaderMap,
        body: axum::body::Body,
    ) -> Result<Mutation, Response> {
        let parse_id = |id: &str| {
            integer(id)
                .ok_or_else(|| issue(json!(["path", "profile_id"]), "int_parsing", INTEGER_TEXT))
        };
        match self {
            Self::Delete(id) => return parse_id(&id).map(Mutation::Delete).map_err(single_issue),
            Self::Apply(id) => return parse_id(&id).map(Mutation::Apply).map_err(single_issue),
            _ => {}
        }
        let bytes = to_bytes(body, BODY_LIMIT)
            .await
            .map_err(|_| status(StatusCode::PAYLOAD_TOO_LARGE, "Request body is too large"))?;
        let body = body_object(headers, &bytes)?;
        match self {
            Self::Fallback => fallback_payload(&body).map(Mutation::Fallback),
            Self::Create => make_label(body.get("label"), true)
                .map(|name| Mutation::Create(name.unwrap_or_default()))
                .map_err(single_issue),
            Self::Update(raw) => {
                let id = parse_id(&raw);
                let patch = update_payload(&body);
                match (id, patch) {
                    (Ok(id), Ok(patch)) => Ok(Mutation::Update(id, patch)),
                    (Ok(_), Err(errors)) => Err(issues(errors)),
                    (Err(error), Ok(_)) => Err(single_issue(error)),
                    (Err(error), Err(mut errors)) => {
                        errors.insert(0, error);
                        Err(issues(errors))
                    }
                }
            }
            Self::Apply(_) | Self::Delete(_) => unreachable!(),
        }
    }
}

fn body_object(headers: &HeaderMap, bytes: &[u8]) -> Result<Map<String, Value>, Response> {
    if bytes.is_empty() {
        return Err(invalid(json!(["body"]), "missing", "Field required"));
    }
    if headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            let essence = value
                .split(';')
                .next()
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase();
            !essence
                .strip_prefix("application/")
                .is_some_and(|kind| kind == "json" || kind.ends_with("+json"))
        })
    {
        return Err(invalid(
            json!(["body"]),
            "model_attributes_type",
            OBJECT_TEXT,
        ));
    }
    let body: Value = serde_json::from_slice(bytes).map_err(|error| {
        let prefix: usize = bytes
            .split_inclusive(|&byte| byte == b'\n')
            .take(error.line().saturating_sub(1))
            .map(<[u8]>::len)
            .sum();
        let point = if error.is_eof() {
            bytes.len()
        } else {
            prefix + error.column().saturating_sub(1)
        };
        let offset = String::from_utf8_lossy(&bytes[..point.min(bytes.len())])
            .chars()
            .count();
        invalid(json!(["body", offset]), "json_invalid", "JSON decode error")
    })?;
    if body.is_null() {
        return Err(invalid(json!(["body"]), "missing", "Field required"));
    }
    let Value::Object(object) = body else {
        return Err(invalid(
            json!(["body"]),
            "model_attributes_type",
            OBJECT_TEXT,
        ));
    };
    Ok(object)
}

fn fallback_payload(object: &Map<String, Value>) -> Result<Option<i32>, Response> {
    let issue = |kind, msg| invalid(json!(["body", FIELD]), kind, msg);
    let value = object
        .get(FIELD)
        .ok_or_else(|| issue("missing", "Field required"))?;
    if value.is_null() {
        return Ok(None);
    }
    let id = json_integer(value).map_err(|(kind, message)| issue(kind, message))?;
    match id {
        ..=0 => Err(issue(
            "greater_than_equal",
            "Input should be greater than or equal to 1",
        )),
        1..=2_147_483_647 => Ok(Some(id as i32)),
        _ => Err(issue(
            "less_than_equal",
            "Input should be less than or equal to 2147483647",
        )),
    }
}

fn make_label(value: Option<&Value>, required: bool) -> Result<Option<String>, Value> {
    let error = |kind, msg| issue(json!(["body", "label"]), kind, msg);
    let Some(value) = value else {
        return if required {
            Err(error("missing", "Field required"))
        } else {
            Ok(None)
        };
    };
    if !required && value.is_null() {
        return Ok(None);
    }
    let label = value
        .as_str()
        .ok_or_else(|| error("string_type", "Input should be a valid string"))?;
    let label =
        label.trim_matches(|ch: char| ch.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&ch));
    match label.chars().count() {
        0 => Err(error("value_error", "Value error, empty")),
        1..=100 if !label.contains('\0') => Ok(Some(label.to_owned())),
        1..=100 => Err(error("value_error", "Value error, invalid label")),
        _ => Err(error("value_error", "Value error, too_long")),
    }
}

fn update_payload(body: &Map<String, Value>) -> Result<profiles::Patch, Vec<Value>> {
    let mut patch = profiles::Patch::default();
    let mut errors = Vec::new();
    match make_label(body.get("label"), false) {
        Ok(label) => patch.label = label,
        Err(e) => errors.push(e),
    }
    let model = |name, patch: &mut profiles::Patch, errors: &mut Vec<Value>| {
        let Some(value) = body.get(name) else { return };
        if value.is_null() {
            patch.models.insert(name, None);
        } else {
            match json_integer(value) {
                Ok(id) => {
                    patch.models.insert(name, Some(id));
                }
                Err((kind, message)) => errors.push(issue(json!(["body", name]), kind, message)),
            }
        }
    };
    for &(name, _) in &profiles::MODELS[1..5] {
        model(name, &mut patch, &mut errors);
    }
    for &name in profiles::REASONING {
        let Some(value) = body.get(name) else {
            continue;
        };
        if value.is_null() {
            patch.reasoning.insert(name, None);
            continue;
        }
        match value.as_str() {
            Some("minimal") => {
                patch.reasoning.insert(name, Some("low".into()));
            }
            Some(v) if profiles::EFFORTS.contains(&v) => {
                patch.reasoning.insert(name, Some(v.into()));
            }
            _ => errors.push(literal_issue(
                name,
                value,
                "Input should be 'none', 'low', 'medium', 'high', 'xhigh' or 'max'",
            )),
        }
    }
    for &(name, _) in profiles::MODELS[5..].iter().chain(&profiles::MODELS[..1]) {
        model(name, &mut patch, &mut errors);
    }
    if let Some(value) = body.get(profiles::POLICY) {
        match value.as_str() {
            Some(v) if profiles::POLICIES.contains(&v) => patch.policy = Some(v.into()),
            _ => errors.push(literal_issue(
                profiles::POLICY,
                value,
                "Input should be 'text_on_failure' or 'disabled'",
            )),
        }
    }
    if errors.is_empty() {
        Ok(patch)
    } else {
        Err(errors)
    }
}

fn literal_issue(field: &str, value: &Value, message: &str) -> Value {
    let message = value.as_str().filter(|s| !s.is_empty()).map_or_else(
        || message.to_owned(),
        |input| message.replace(input, "<redacted>"),
    );
    issue(json!(["body", field]), "literal_error", message)
}

fn json_integer(value: &Value) -> Result<i64, (&'static str, &'static str)> {
    Ok(match value {
        Value::Bool(value) => i64::from(*value),
        Value::String(value) => integer(value).ok_or(("int_parsing", INTEGER_TEXT))?,
        Value::Number(number) => match number.as_i64().or_else(|| integer(&number.to_string())) {
            Some(id) => id,
            None => {
                let Some(float) = number.as_f64() else {
                    return Err(("finite_number", "Input should be a finite number"));
                };
                if float.fract() != 0.0 {
                    return Err((
                        "int_from_float",
                        "Input should be a valid integer, got a number with a fractional part",
                    ));
                }
                float as i64
            }
        },
        _ => return Err(("int_type", "Input should be a valid integer")),
    })
}

fn integer(raw: &str) -> Option<i64> {
    let raw = raw.trim();
    let digits = match raw.split_once('.') {
        Some((digits, decimals))
            if !decimals.is_empty() && decimals.bytes().all(|byte| byte == b'0') =>
        {
            digits
        }
        Some(_) => return None,
        None => raw,
    };
    let bytes = digits.as_bytes();
    if bytes.iter().enumerate().any(|(i, byte)| {
        *byte == b'_'
            && (i == 0
                || !bytes[i - 1].is_ascii_digit()
                || !bytes.get(i + 1).is_some_and(u8::is_ascii_digit))
    }) {
        return None;
    }
    digits
        .replace('_', "")
        .parse()
        .or_else(|error: std::num::ParseIntError| match error.kind() {
            std::num::IntErrorKind::PosOverflow => Ok(i64::MAX),
            std::num::IntErrorKind::NegOverflow => Ok(i64::MIN),
            _ => Err(error),
        })
        .ok()
}

fn invalid(location: Value, kind: &str, message: &str) -> Response {
    single_issue(issue(location, kind, message))
}

fn issue(location: Value, kind: &str, message: impl Into<String>) -> Value {
    json!({"loc": location, "type": kind, "msg": message.into()})
}

fn single_issue(issue: Value) -> Response {
    issues(vec![issue])
}

fn issues(issues: Vec<Value>) -> Response {
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        Json(json!({"detail": issues})),
    )
        .into_response()
}

fn status(code: StatusCode, message: impl Into<String>) -> Response {
    (code, Json(json!({"detail": message.into()}))).into_response()
}

fn internal() -> Response {
    (StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error").into_response()
}

fn database_error(error: &Error) -> Response {
    let code = error.as_database_error().and_then(|error| error.code());
    eprintln!(
        "Native LLM profile write failed ({})",
        code.as_deref().unwrap_or("unknown")
    );
    internal()
}
