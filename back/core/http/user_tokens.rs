//! Browser-only management of personal API tokens on the native listener.

use std::sync::Arc;

use axum::{
    Router,
    extract::{Path, Request, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Json, Response},
    routing::{get, put},
};
use galaris_database::{PgConnection, PgPool, Postgres, Transaction, query};
use galaris_i18n::{default_language, resolve_language, t};
use galaris_params::ParameterEncryption;
use galaris_user::{
    access::{AccessIdentity, AccessMethod, preferred_language},
    personal_tokens,
};
use serde_json::{Value, json};

use crate::{
    application_route::{ApplicationReads, reject_method, secure_routes},
    browser_login::{internal_error, issue, request_json, request_object, validation_error, value},
    readiness::HttpError,
    user_directory::{input_error, integer},
};

const WEB_SESSION_REQUIRED: &str = "user_api.errors.web_session_required";
const TOKEN_NOT_FOUND: &str = "user_api.errors.token_not_found";

#[derive(Clone)]
struct Context {
    reader: ApplicationReads,
    writer: PgPool,
    encryption: Option<Arc<ParameterEncryption>>,
}

pub(crate) fn router(
    reader: PgPool,
    writer: PgPool,
    encryption: Option<Arc<ParameterEncryption>>,
) -> Router {
    secure_routes(
        Router::new()
            .route(
                "/api/auth/me/tokens",
                get(list)
                    .head(reject_method)
                    .post(create)
                    .fallback(reject_method),
            )
            .route(
                "/api/auth/me/tokens/{token_id}",
                put(update).delete(revoke).fallback(reject_method),
            )
            .with_state(Context {
                reader: ApplicationReads::with_encryption(reader, encryption.clone()),
                writer,
                encryption,
            }),
    )
}

async fn list(State(context): State<Context>, headers: HeaderMap) -> Response {
    let encryption = context.encryption;
    context
        .reader
        .authorized_response(&headers, &["user"], move |connection, caller| {
            Box::pin(async move {
                if !matches!(caller.identity.method, AccessMethod::BrowserJwt { .. }) {
                    let detail = caller.message(connection, WEB_SESSION_REQUIRED).await?;
                    return Ok((StatusCode::FORBIDDEN, Json(HttpError { detail })).into_response());
                }
                let rows =
                    personal_tokens::list(connection, caller.identity.user_id, |encrypted| {
                        encryption.as_ref()?.decrypt_credential(encrypted).ok()
                    })
                    .await?;
                Ok(Json(rows).into_response())
            })
        })
        .await
}

async fn create(State(context): State<Context>, headers: HeaderMap, request: Request) -> Response {
    let actor = match actor(&context, &headers).await {
        Ok(actor) => actor,
        Err(denial) => return denial,
    };
    let raw = match request_json(request).await {
        Ok(raw) => raw,
        Err(invalid) => return invalid,
    };
    let fields = match fields(&raw, false) {
        Ok(fields) => fields,
        Err(errors) => return validation_error(errors),
    };
    let Some(encryption) = context.encryption.as_ref() else {
        return internal_error();
    };
    let mut tx = match write(&context, &headers, actor.user_id).await {
        Ok(tx) => tx,
        Err(denial) => return denial,
    };
    let result = personal_tokens::create(
        &mut tx,
        actor.user_id,
        fields.label,
        fields.enabled.unwrap_or(true),
        |plaintext| encryption.fernet().encrypt(plaintext.as_bytes()),
    )
    .await;
    match result {
        Ok(response) => match tx.commit().await {
            Ok(()) => (StatusCode::CREATED, Json(response)).into_response(),
            Err(_) => internal_error(),
        },
        Err(_) => internal_error(),
    }
}

async fn update(
    State(context): State<Context>,
    Path(raw_id): Path<String>,
    headers: HeaderMap,
    request: Request,
) -> Response {
    let actor = match actor(&context, &headers).await {
        Ok(actor) => actor,
        Err(denial) => return denial,
    };
    let raw = match request_json(request).await {
        Ok(raw) => raw,
        Err(invalid) => return invalid,
    };
    let parsed = integer(&raw_id);
    let mut errors = Vec::new();
    if parsed.is_none() {
        errors.push(invalid_id(&raw_id));
    }
    let fields = match fields(&raw, true) {
        Ok(fields) if errors.is_empty() => fields,
        Ok(_) => return validation_error(errors),
        Err(mut invalid) => {
            errors.append(&mut invalid);
            return validation_error(errors);
        }
    };
    let Some(id) = parsed.and_then(|id| i32::try_from(id).ok()) else {
        return missing(&context, actor.user_id).await;
    };
    let mut tx = match write(&context, &headers, actor.user_id).await {
        Ok(tx) => tx,
        Err(denial) => return denial,
    };
    match personal_tokens::update(
        &mut tx,
        actor.user_id,
        id,
        fields.label,
        fields.enabled,
        |encrypted| {
            context
                .encryption
                .as_ref()?
                .decrypt_credential(encrypted)
                .ok()
        },
    )
    .await
    {
        Ok(Some(response)) => match tx.commit().await {
            Ok(()) => Json(response).into_response(),
            Err(_) => internal_error(),
        },
        Ok(None) => {
            localized(
                &mut tx,
                actor.user_id,
                StatusCode::NOT_FOUND,
                TOKEN_NOT_FOUND,
            )
            .await
        }
        Err(_) => internal_error(),
    }
}

async fn revoke(
    State(context): State<Context>,
    Path(raw_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let actor = match actor(&context, &headers).await {
        Ok(actor) => actor,
        Err(denial) => return denial,
    };
    let Some(parsed) = integer(&raw_id) else {
        return validation_error(vec![invalid_id(&raw_id)]);
    };
    let Ok(id) = i32::try_from(parsed) else {
        return missing(&context, actor.user_id).await;
    };
    let mut tx = match write(&context, &headers, actor.user_id).await {
        Ok(tx) => tx,
        Err(denial) => return denial,
    };
    match personal_tokens::revoke(&mut tx, actor.user_id, id).await {
        Ok(true) => match tx.commit().await {
            Ok(()) => StatusCode::NO_CONTENT.into_response(),
            Err(_) => internal_error(),
        },
        Ok(false) => {
            localized(
                &mut tx,
                actor.user_id,
                StatusCode::NOT_FOUND,
                TOKEN_NOT_FOUND,
            )
            .await
        }
        Err(_) => internal_error(),
    }
}

async fn actor(context: &Context, headers: &HeaderMap) -> Result<AccessIdentity, Response> {
    let actor = context.reader.authorize(headers, &["user"]).await?;
    if matches!(actor.method, AccessMethod::BrowserJwt { .. }) {
        return Ok(actor);
    }
    let Ok(mut connection) = context.reader.pool().acquire().await else {
        return Err(internal_error());
    };
    Err(localized(
        &mut connection,
        actor.user_id,
        StatusCode::FORBIDDEN,
        WEB_SESSION_REQUIRED,
    )
    .await)
}

async fn write(
    context: &Context,
    headers: &HeaderMap,
    user_id: i32,
) -> Result<Transaction<'static, Postgres>, Response> {
    let mut tx = context.writer.begin().await.map_err(|_| internal_error())?;
    query("SET TRANSACTION ISOLATION LEVEL READ COMMITTED")
        .execute(&mut *tx)
        .await
        .map_err(|_| internal_error())?;
    let locked = personal_tokens::lock_owner(&mut tx, user_id)
        .await
        .map_err(|_| internal_error())?;
    // Let logout/password changes revoke authority while the request waits,
    // but do not perform even an idempotent write under the stale bearer.
    let current = context
        .reader
        .authorize_on(&mut tx, headers, &["user"])
        .await?;
    if !locked
        || current.user_id != user_id
        || !matches!(current.method, AccessMethod::BrowserJwt { .. })
    {
        return Err(internal_error());
    }
    Ok(tx)
}

async fn missing(context: &Context, user_id: i32) -> Response {
    let Ok(mut connection) = context.reader.pool().acquire().await else {
        return internal_error();
    };
    localized(
        &mut connection,
        user_id,
        StatusCode::NOT_FOUND,
        TOKEN_NOT_FOUND,
    )
    .await
}

async fn localized(
    connection: &mut PgConnection,
    user_id: i32,
    status: StatusCode,
    key: &'static str,
) -> Response {
    let Ok(instance) = galaris_params::instance_default_language(connection).await else {
        return internal_error();
    };
    let Ok(preferred) = preferred_language(connection, user_id).await else {
        return internal_error();
    };
    let default = default_language(instance.as_deref());
    let detail = t(
        key,
        resolve_language(preferred.as_deref(), None, default),
        default,
    );
    (status, Json(HttpError { detail })).into_response()
}

struct Fields<'a> {
    label: Option<&'a str>,
    enabled: Option<bool>,
}

fn fields(raw: &Value, patch: bool) -> Result<Fields<'_>, Vec<Value>> {
    if !patch && raw.is_null() {
        return Ok(Fields {
            label: None,
            enabled: None,
        });
    }
    let object = request_object(raw)?;
    let mut errors = Vec::new();
    let label = value(object, "label", false, false, &mut errors);
    let enabled = match object.get("enabled") {
        None => None,
        Some(Value::Null) if patch => None,
        Some(Value::Bool(value)) => Some(*value),
        Some(value) => {
            let decoded = match value {
                Value::Number(number) => match number.as_f64() {
                    Some(0.0) => Some(false),
                    Some(1.0) => Some(true),
                    _ => None,
                },
                Value::String(value) => match value.to_ascii_lowercase().as_str() {
                    "1" | "true" | "on" | "yes" | "t" | "y" => Some(true),
                    "0" | "false" | "off" | "no" | "f" | "n" => Some(false),
                    _ => None,
                },
                _ => None,
            };
            if decoded.is_none() {
                let (kind, message) = if value.is_string() || value.as_i64().is_some() {
                    (
                        "bool_parsing",
                        "Input should be a valid boolean, unable to interpret input",
                    )
                } else {
                    ("bool_type", "Input should be a valid boolean")
                };
                errors.push(issue(json!(["body", "enabled"]), kind, message));
            }
            decoded
        }
    };
    if errors.is_empty() {
        Ok(Fields { label, enabled })
    } else {
        Err(errors)
    }
}

fn invalid_id(raw: &str) -> Value {
    input_error(
        "path",
        "token_id",
        "int_parsing",
        "Input should be a valid integer, unable to parse string as an integer",
        raw,
    )
}
