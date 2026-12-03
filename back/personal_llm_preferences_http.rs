//! Browser-only settings for personal LLM profiles and voices.

use axum::{
    Router,
    body::to_bytes,
    extract::{Path, RawQuery, Request, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Json, Response},
    routing::get,
};
use galaris_database::{Error, PgConnection, PgPool};
use galaris_http::{ApplicationReads, AuthorizedRead, query_fields, reject_method, secure_routes};
use galaris_llm::personal_preferences::{self as preferences, OptionRead, Rejection};
use galaris_user::{
    access::{AccessMethod, lock_bound_credential},
    admin_account::{SettingError, SettingsWriteFuture},
    admin_directory,
};
use serde_json::{Map, Value, json};

const USER: &[&str] = &["user"];
const READ_USER: &[&str] = &["READ_USER", "UPDATE_USER"];
const WEB: &str = "user_api.errors.web_session_required";
const LIMIT: usize = 64 * 1024;
const PROFILE_UNAVAILABLE: &str = "personal_speech.profile_unavailable";
const VOICE_UNAVAILABLE: &str = "personal_speech.voice_unavailable";
const INCLUDE_NATIVE: &str = "include_native_voices";
const OBJECT_TEXT: &str = "Input should be a valid dictionary or object to extract fields from";
const INTEGER_TEXT: &str = "Input should be a valid integer, unable to parse string as an integer";

#[derive(Clone)]
struct Context {
    api: ApplicationReads,
    writer: PgPool,
}

pub fn router(api: ApplicationReads, writer: PgPool) -> Router {
    secure_routes(
        Router::new()
            .route(
                "/api/llm/me/preferences",
                get(read)
                    .head(reject_method)
                    .put(write)
                    .fallback(reject_method),
            )
            .route(
                "/api/llm/me/options",
                get(options).head(reject_method).fallback(reject_method),
            )
            .route(
                "/api/llm/users/{user_id}/preferences",
                get(read_admin).head(reject_method).fallback(reject_method),
            )
            .with_state(Context { api, writer }),
    )
}

async fn localized(
    db: &mut PgConnection,
    caller: &AuthorizedRead,
    status: StatusCode,
    key: &'static str,
) -> Result<Response, Error> {
    Ok(detail(status, caller.message(db, key).await?))
}

async fn read(State(context): State<Context>, headers: HeaderMap) -> Response {
    context
        .api
        .authorized_response(&headers, USER, |db, caller| {
            Box::pin(async move {
                if !matches!(caller.identity.method, AccessMethod::BrowserJwt { .. }) {
                    return localized(db, &caller, StatusCode::FORBIDDEN, WEB).await;
                }
                Ok(Json(preferences::read(db, caller.identity.user_id).await?).into_response())
            })
        })
        .await
}

async fn read_admin(
    State(context): State<Context>,
    headers: HeaderMap,
    Path(raw): Path<String>,
) -> Response {
    let api = context.api.clone();
    let forwarded = headers.clone();
    context
        .api
        .authorized_response(&headers, USER, move |db, caller| {
            Box::pin(async move {
                if !matches!(caller.identity.method, AccessMethod::BrowserJwt { .. }) {
                    return localized(db, &caller, StatusCode::FORBIDDEN, WEB).await;
                }
                if let Err(denial) = api.authorize_context_on(db, &forwarded, READ_USER).await {
                    return Ok(denial);
                }
                let id = match preferences::parse_integer(&Value::String(raw)) {
                    Ok(id) => i32::try_from(id).ok(),
                    Err(_) => {
                        return Ok(invalid(vec![issue(
                            json!(["path", "user_id"]),
                            "int_parsing",
                            INTEGER_TEXT,
                        )]));
                    }
                };
                if let Some(id) = id
                    && admin_directory::detail(db, id).await?.is_some()
                {
                    return Ok(Json(preferences::read(db, id).await?).into_response());
                }
                localized(
                    db,
                    &caller,
                    StatusCode::NOT_FOUND,
                    "personal_speech.user_unavailable",
                )
                .await
            })
        })
        .await
}

/// Compose only the registered LLM section into the existing account write.
/// The preferences owner uses local catalogue metadata and never makes a
/// provider request. No settings values are returned by the account writer.
pub fn write_admin_section<'a>(
    db: &'a mut PgConnection,
    user: i32,
    name: &'a str,
    fields: &'a Map<String, Value>,
) -> SettingsWriteFuture<'a> {
    Box::pin(async move {
        if name != "models" {
            return Err(SettingError::UnknownSection);
        }
        let selection = preferences::parse_selection(fields)
            .map_err(|_| SettingError::Invalid("Invalid personal model preferences"))?;
        preferences::write(db, user, &selection)
            .await
            .map_err(|error| match error {
                Rejection::ProfileUnavailable => SettingError::Localized(PROFILE_UNAVAILABLE),
                Rejection::VoiceUnavailable => SettingError::Localized(VOICE_UNAVAILABLE),
                Rejection::Database(error) => SettingError::Database(error),
            })
    })
}

async fn options(
    State(context): State<Context>,
    headers: HeaderMap,
    RawQuery(raw): RawQuery,
) -> Response {
    context
        .api
        .authorized_response(&headers, USER, move |db, caller| {
            Box::pin(async move {
                if !matches!(caller.identity.method, AccessMethod::BrowserJwt { .. }) {
                    return localized(db, &caller, StatusCode::FORBIDDEN, WEB).await;
                }
                let query = query_fields(raw.as_deref());
                let include_native = match query
                    .get(INCLUDE_NATIVE)
                    .map(|value| value.to_ascii_lowercase())
                    .as_deref()
                {
                    None | Some("1" | "true" | "t" | "on" | "yes" | "y") => true,
                    Some("0" | "false" | "f" | "off" | "no" | "n") => false,
                    Some(_) => {
                        return Ok(invalid(vec![issue(
                            json!(["query", INCLUDE_NATIVE]),
                            "bool_parsing",
                            "Input should be a valid boolean, unable to interpret input",
                        )]));
                    }
                };
                Ok(match preferences::options(db, include_native).await? {
                    OptionRead::Local(choices) => Json(choices).into_response(),
                    OptionRead::RequiresNativeDiscovery => detail(
                        StatusCode::NOT_IMPLEMENTED,
                        "Native voice discovery is not available on the standalone server",
                    ),
                })
            })
        })
        .await
}

async fn write(State(context): State<Context>, request: Request) -> Response {
    let preliminary = match context.api.authorize(request.headers(), USER).await {
        Ok(identity) => identity,
        Err(denial) => return denial,
    };
    if !matches!(preliminary.method, AccessMethod::BrowserJwt { .. }) {
        let Ok(mut db) = context.api.pool().acquire().await else {
            return internal();
        };
        let caller = AuthorizedRead {
            identity: preliminary,
            codes: Vec::new(),
        };
        return localized(&mut db, &caller, StatusCode::FORBIDDEN, WEB)
            .await
            .unwrap_or_else(|_| internal());
    }
    let (parts, body) = request.into_parts();
    let Ok(bytes) = to_bytes(body, LIMIT).await else {
        return detail(StatusCode::PAYLOAD_TOO_LARGE, "Request body is too large");
    };
    let selection = match body_object(&parts.headers, &bytes).and_then(|fields| {
        preferences::parse_selection(&fields).map_err(|errors| {
            errors
                .into_iter()
                .map(|error| {
                    let location = match error.field {
                        Some(field) => json!(["body", field]),
                        None => json!(["body"]),
                    };
                    issue(location, error.kind, error.message)
                })
                .collect()
        })
    }) {
        Ok(selection) => selection,
        Err(errors) => return invalid(errors),
    };
    let Ok(mut tx) = context.writer.begin().await else {
        return internal();
    };
    let live =
        match lock_bound_credential(&mut tx, preliminary.user_id, preliminary.bound_credential())
            .await
        {
            Ok(live) => live,
            Err(error) => return database_error(&error),
        };
    let caller = match context
        .api
        .authorize_context_on(&mut tx, &parts.headers, USER)
        .await
    {
        Ok(caller) => caller,
        Err(denial) => return denial,
    };
    if !live || caller.identity != preliminary {
        return localized(&mut tx, &caller, StatusCode::FORBIDDEN, WEB)
            .await
            .unwrap_or_else(|_| internal());
    }
    let rejection = match preferences::write(&mut tx, caller.identity.user_id, &selection).await {
        Ok(()) => None,
        Err(Rejection::ProfileUnavailable) => Some(PROFILE_UNAVAILABLE),
        Err(Rejection::VoiceUnavailable) => Some(VOICE_UNAVAILABLE),
        Err(Rejection::Database(error)) => return database_error(&error),
    };
    if let Some(key) = rejection {
        return localized(&mut tx, &caller, StatusCode::BAD_REQUEST, key)
            .await
            .unwrap_or_else(|_| internal());
    }
    if let Err(error) = tx.commit().await {
        return database_error(&error);
    }
    Json(selection).into_response()
}

fn body_object(headers: &HeaderMap, bytes: &[u8]) -> Result<Map<String, Value>, Vec<Value>> {
    if bytes.is_empty() {
        return Err(vec![issue(json!(["body"]), "missing", "Field required")]);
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
        return Err(vec![issue(
            json!(["body"]),
            "model_attributes_type",
            OBJECT_TEXT,
        )]);
    }
    let value: Value = serde_json::from_slice(bytes).map_err(|error| {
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
        vec![issue(
            json!(["body", offset]),
            "json_invalid",
            "JSON decode error",
        )]
    })?;
    if value.is_null() {
        return Err(vec![issue(json!(["body"]), "missing", "Field required")]);
    }
    match value {
        Value::Object(fields) => Ok(fields),
        _ => Err(vec![issue(
            json!(["body"]),
            "model_attributes_type",
            OBJECT_TEXT,
        )]),
    }
}

fn issue(location: Value, kind: &str, message: impl Into<String>) -> Value {
    json!({"loc":location, "type":kind, "msg":message.into()})
}

fn invalid(errors: Vec<Value>) -> Response {
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        Json(json!({"detail":errors})),
    )
        .into_response()
}

fn detail(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"detail":message}))).into_response()
}

fn internal() -> Response {
    (StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error").into_response()
}

fn database_error(error: &Error) -> Response {
    let code = error.as_database_error().and_then(|error| error.code());
    eprintln!(
        "Native personal LLM preferences write failed ({})",
        code.as_deref().unwrap_or("unknown")
    );
    internal()
}
