//! Authenticated HTTP projections. User, Authorize and Params own their rules.

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::{Path, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware;
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, put};
use galaris_authorize::role_privileges;
use galaris_database::{PgConnection, PgPool, query};
use galaris_i18n::{Language, default_language, render_prompt, resolve_language, t};
use galaris_params::{ParamReadError, ParameterEncryption};
use galaris_params::mutation::{self, LockedParameter, Outcome, ParamUpdate, PromptAction};
use galaris_user::access::{AccessAuthenticator, AccessIdentity, AccessSurface, preferred_language};
use serde::Serialize;
use serde_json::{Value, json};

use crate::browser_login::{issue, request_json, request_object, validation_error, value};
use crate::readiness::{method_not_allowed, security_headers};

#[derive(Clone)]
struct Context {
    pool: PgPool,
    writer: PgPool,
    encryption: Option<Arc<ParameterEncryption>>,
}

#[derive(Clone, Copy)]
enum Projection {
    MyPrivileges,
    Params,
}

pub fn deployment_encryption() -> Option<Arc<ParameterEncryption>> {
    // The health-only preview can run before the durable key has been initialized.
    // Credentialed requests still require the real deployment key and never seed it.
    std::env::var("ENCRYPTION_MASTER_KEY")
        .ok()
        .filter(|master| {
            std::env::var("APP_ENV").as_deref() == Ok("dev") || master.trim().chars().count() >= 32
        })
        .and_then(|master| ParameterEncryption::new(&master).ok())
        .map(Arc::new)
}

pub(crate) fn router(pool: PgPool, writer: PgPool, encryption: Option<Arc<ParameterEncryption>>) -> Router {
    Router::new()
        .route(
            "/api/authorize/my-privileges",
            get(my_privileges)
                .head(method_not_allowed)
                .fallback(method_not_allowed),
        )
        .route(
            "/api/params",
            get(params)
                .head(method_not_allowed)
                .fallback(method_not_allowed),
        )
        .route("/api/params/{name}", put(put_parameter).fallback(put_method_not_allowed))
        .layer(middleware::map_response(security_headers))
        .with_state(Context { pool, writer, encryption })
}

async fn my_privileges(State(context): State<Context>, headers: HeaderMap) -> Response {
    project(context, headers, Projection::MyPrivileges).await
}

async fn params(State(context): State<Context>, headers: HeaderMap) -> Response {
    project(context, headers, Projection::Params).await
}

pub(crate) fn bearer(headers: &HeaderMap) -> Option<&str> {
    // The existing HTTP transport accepts the first value after the exact
    // "Bearer " prefix. Neither cookies nor request-supplied role hints grant access.
    headers
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")?
        .split(' ')
        .next()
        .filter(|token| !token.is_empty())
}

async fn project(context: Context, headers: HeaderMap, projection: Projection) -> Response {
    let Some(token) = bearer(&headers) else {
        return anonymous(&context).await;
    };
    match project_authenticated(&context, token, projection).await {
        Ok(response) => response,
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

async fn project_authenticated(
    context: &Context,
    token: &str,
    projection: Projection,
) -> Result<Response, ParamReadError> {
    let encryption = context.encryption.as_ref().ok_or(ParamReadError::InvalidEncryptionKey)?;
    let mut snapshot = context.pool.begin().await?;
    // Authentication, exact role resolution and projected parameter values are
    // one observation. The next request sees a committed revocation immediately.
    query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *snapshot)
        .await?;
    let signing_key = encryption.auth_signing_key(&mut snapshot).await?;
    let verifier = AccessAuthenticator::new(&signing_key).map_err(|_| ParamReadError::InvalidSecret)?;
    let identity = verifier.authenticate_bearer(&mut snapshot, token, AccessSurface::Http).await?;
    let response = match identity {
        None => unauthorized(instance_language(&mut snapshot).await?),
        Some(identity) => match projection {
            Projection::MyPrivileges => {
                let codes = match identity.role_id {
                    Some(role) => role_privileges::active_role_codes(&mut snapshot, identity.user_id, role).await?,
                    None => Vec::new(),
                };
                Json(codes).into_response()
            }
            Projection::Params => {
                let codes = role_privileges::effective_codes(&mut snapshot, identity.user_id, identity.role_id).await?;
                match galaris_params::list(&mut snapshot, &codes, encryption).await {
                    Ok(params) => Json(params).into_response(),
                    Err(ParamReadError::Forbidden) => forbidden(&mut snapshot, identity.user_id).await?,
                    Err(error) => return Err(error),
                }
            }
        },
    };
    snapshot.commit().await?;
    Ok(response)
}

async fn anonymous(context: &Context) -> Response {
    let language = tokio::time::timeout(Duration::from_secs(1), async {
        let mut connection = context.pool.acquire().await?;
        galaris_params::instance_default_language(&mut connection).await
    })
    .await
    .ok()
    .and_then(Result::ok)
    .flatten();
    unauthorized(default_language(language.as_deref()))
}

async fn put_method_not_allowed() -> impl IntoResponse {
    (StatusCode::METHOD_NOT_ALLOWED, [(header::ALLOW, "PUT")], Json(Detail { detail: "Method Not Allowed" }))
}

async fn put_parameter(
    State(context): State<Context>, Path(name): Path<String>, request: Request,
) -> Response {
    let Some(token) = bearer(request.headers()).map(str::to_owned) else {
        return anonymous(&context).await;
    };
    let Some(encryption) = context.encryption.as_ref() else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let checked = async {
        let mut reader = context.pool.acquire().await?;
        check_write(&mut reader, &token, encryption).await
    }.await;
    match checked {
        Ok(Ok(_)) => {}
        Ok(Err(response)) => return response,
        Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }

    // The coarse edit gate precedes reading an unauthenticated or forbidden caller's body.
    let raw = match request_json(request).await {
        Ok(raw) => raw,
        Err(response) => return response,
    };
    let input = match parse_update(&raw) {
        Ok(input) => input,
        Err(errors) => return validation_error(errors),
    };
    save_parameter(&context, name, &token, encryption, input)
        .await
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

async fn check_write(
    connection: &mut PgConnection, token: &str, encryption: &ParameterEncryption,
) -> Result<Result<AccessIdentity, Response>, ParamReadError> {
    let signing_key = encryption.auth_signing_key(connection).await?;
    let verifier = AccessAuthenticator::new(&signing_key).map_err(|_| ParamReadError::InvalidSecret)?;
    let Some(identity) = verifier.authenticate_bearer(connection, token, AccessSurface::Http).await? else {
        return Ok(Err(unauthorized(instance_language(connection).await?)));
    };
    let codes = role_privileges::effective_codes(connection, identity.user_id, identity.role_id).await?;
    let required = mutation::write_privilege_codes()?;
    if !required.iter().any(|code| codes.contains(code)) {
        return Ok(Err(forbidden_for(connection, identity.user_id, required).await?));
    }
    Ok(Ok(identity))
}

async fn save_parameter(
    context: &Context, name: String, token: &str, encryption: &ParameterEncryption, input: ParamUpdate,
) -> Result<Response, ParamReadError> {
    let transaction = context.writer.begin().await?;
    let mut locked = LockedParameter::acquire(transaction, name.clone()).await?;
    // This transaction is READ COMMITTED. A credential or grant revoked
    // while waiting for the parameter row is observed before writing.
    let identity = match check_write(locked.connection(), token, encryption).await? {
        Ok(identity) => identity,
        Err(response) => return Ok(response),
    };
    let result = locked.apply(identity.user_id, identity.role_id, input, encryption).await?;
    Ok(match result {
        Outcome::Saved(response) => Json(response).into_response(),
        Outcome::NotFound => {
            let mut connection = context.pool.acquire().await?;
            let (language, default) = request_language(&mut connection, identity.user_id).await?;
            let template = t("params_api.errors.not_found", language, default);
            let detail = render_prompt(template, &[], &[("name", Some(&name))]);
            (StatusCode::NOT_FOUND, Json(Detail { detail: &detail })).into_response()
        }
        Outcome::Forbidden => (StatusCode::FORBIDDEN, Json(Detail { detail: "Missing parameter domain privilege" })).into_response(),
        Outcome::GoalSettings => (StatusCode::FORBIDDEN, Json(Detail { detail: "Use the Goal settings API" })).into_response(),
        Outcome::Invalid(detail) => (StatusCode::UNPROCESSABLE_ENTITY, Json(Detail { detail })).into_response(),
        Outcome::NotPorted => (StatusCode::NOT_IMPLEMENTED, Json(Detail {
            detail: "This parameter is still updated by the full application",
        })).into_response(),
    })
}

fn parse_update(raw: &Value) -> Result<ParamUpdate, Vec<Value>> {
    let body = request_object(raw)?;
    let mut errors = Vec::new();
    let value = value(body, "value", false, false, &mut errors).map(str::to_owned);
    let clear_secret = match body.get("clear_secret") {
        None => Some(false),
        Some(Value::Bool(value)) => Some(*value),
        Some(Value::String(value)) => mutation::parse_bool(value),
        Some(Value::Number(value)) if value.as_f64() == Some(1.0) => Some(true),
        Some(Value::Number(value)) if value.as_f64() == Some(0.0) => Some(false),
        _ => None,
    };
    if clear_secret.is_none() {
        errors.push(issue(json!(["body", "clear_secret"]), "bool_parsing", "Input should be a valid boolean"));
    }
    let prompt_action = match body.get("prompt_action") {
        None | Some(Value::Null) => None,
        Some(Value::String(value)) if value == "keep_custom" => Some(PromptAction::KeepCustom),
        Some(Value::String(value)) if value == "use_default" => Some(PromptAction::UseDefault),
        _ => {
            errors.push(issue(json!(["body", "prompt_action"]), "literal_error", "Input should be 'keep_custom' or 'use_default'"));
            None
        }
    };
    match clear_secret {
        Some(clear_secret) if errors.is_empty() => Ok(ParamUpdate { value, clear_secret, prompt_action }),
        _ => Err(errors),
    }
}

pub(crate) async fn instance_language(connection: &mut PgConnection) -> Result<Language, ParamReadError> {
    let value = galaris_params::instance_default_language(connection).await?;
    Ok(default_language(value.as_deref()))
}

#[derive(Serialize)]
struct Detail<'a> {
    detail: &'a str,
}

fn unauthorized(language: Language) -> Response {
    (
        StatusCode::UNAUTHORIZED,
        [(header::WWW_AUTHENTICATE, "Bearer")],
        Json(Detail { detail: t("authorize_api.errors.not_authenticated", language, language) }),
    )
        .into_response()
}

async fn forbidden(connection: &mut PgConnection, user_id: i32) -> Result<Response, ParamReadError> {
    forbidden_for(connection, user_id, galaris_params::read_privilege_codes()?).await
}

async fn request_language(connection: &mut PgConnection, user_id: i32) -> Result<(Language, Language), ParamReadError> {
    let instance_default = instance_language(connection).await?;
    let preferred = preferred_language(connection, user_id).await?;
    let language = resolve_language(preferred.as_deref(), None, instance_default);
    Ok((language, instance_default))
}

async fn forbidden_for(connection: &mut PgConnection, user_id: i32, codes: &[String]) -> Result<Response, ParamReadError> {
    let (language, instance_default) = request_language(connection, user_id).await?;
    let template = t("authorize_api.errors.missing_privilege", language, instance_default);
    let privileges = codes.iter()
        .map(|code| format!("'{code}'"))
        .collect::<Vec<_>>()
        .join(", ");
    let list = format!("[{privileges}]");
    let detail = render_prompt(template, &[], &[("privileges", Some(&list))]);
    Ok((StatusCode::FORBIDDEN, Json(Detail { detail: &detail })).into_response())
}
