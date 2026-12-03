//! Existing frontend invitation acceptance. SMTP issuance remains independent.

use std::{sync::Arc, time::Instant};

use axum::{
    Router,
    extract::{Request, State},
    http::{HeaderMap, StatusCode, header},
    middleware,
    response::{IntoResponse, Json, Response},
    routing::post,
};
use galaris_database::{PgConnection, PgPool};
use galaris_i18n::{resolve_language, t};
use galaris_params::ParameterEncryption;
use galaris_user::{
    access::{AccessAuthenticator, AccessSurface, preferred_language},
    invitation::{self, AcceptError},
    registration::{RegistrationProjection, validate_password},
};
use serde_json::{Value, json};

use crate::browser_login::{
    RequestLimit, connection_peer, internal_error, issue, rate_limited, request_json,
    request_object, validation_error, value,
};
use crate::protected_routes::{bearer, deployment_encryption, instance_language};
use crate::readiness::security_headers;
use crate::signup::{RegistrationObserver, password_issue};

const RATE_ATTEMPTS: u64 = 10;

#[derive(Clone)]
struct Context {
    writer: PgPool,
    encryption: Option<Arc<ParameterEncryption>>,
    project: RegistrationProjection,
    observe: Option<RegistrationObserver>,
    rate: Arc<RequestLimit<()>>,
}

pub fn router(
    writer: PgPool,
    project: RegistrationProjection,
    observe: Option<RegistrationObserver>,
) -> Router {
    Router::new()
        .route("/api/auth/invitations/accept", post(accept).fallback(method_required))
        .layer(middleware::map_response(security_headers))
        .with_state(Context {
            writer,
            encryption: deployment_encryption(),
            project,
            observe,
            rate: Arc::default(),
        })
}

async fn method_required() -> impl IntoResponse {
    (
        StatusCode::METHOD_NOT_ALLOWED,
        [(header::ALLOW, "POST")],
        Json(json!({"detail":"Method Not Allowed"})),
    )
}

fn validate(raw: &Value) -> Result<(&str, &str), Vec<Value>> {
    let fields = request_object(raw)?;
    let mut errors = Vec::new();
    let token = value(fields, "token", false, true, &mut errors);
    if token.is_some_and(|token| !invitation::valid_token(token)) {
        errors.push(issue(
            json!(["body", "token"]),
            "string_pattern_mismatch",
            "String should match pattern '^[A-Za-z0-9_-]{43}$'",
        ));
    }
    let password = value(fields, "password", false, true, &mut errors);
    if let Some(password) = password && let Err(problem) = validate_password(password) {
        errors.push(password_issue(problem));
    }
    let confirmation = value(fields, "password_confirmation", false, true, &mut errors);
    if confirmation.is_some_and(|confirmation| confirmation.chars().count() > 72) {
        errors.push(issue(
            json!(["body", "password_confirmation"]),
            "string_too_long",
            "String should have at most 72 characters",
        ));
    }
    if errors.is_empty() && let (Some(token), Some(password), Some(confirmation)) = (token, password, confirmation) {
        if password == confirmation {
            return Ok((token, password));
        }
        errors.push(issue(json!(["body"]), "value_error", "Value error, Passwords do not match"));
    }
    Err(errors)
}

async fn accept(State(context): State<Context>, request: Request) -> Response {
    let Some(peer) = connection_peer(&request) else {
        return internal_error();
    };
    let headers = request.headers().clone();
    let raw = match request_json(request).await {
        Ok(raw) => raw,
        Err(response) => return response,
    };
    if !context.rate.admit(peer, (), RATE_ATTEMPTS, Instant::now()) {
        return rate_limited(RATE_ATTEMPTS);
    }
    let (token, password) = match validate(&raw) {
        Ok(fields) => fields,
        Err(errors) => return validation_error(errors),
    };
    let Ok(mut writer) = context.writer.acquire().await else {
        return internal_error();
    };
    match invitation::accept(&mut writer, token, password, context.project).await {
        Ok(Some(user)) => {
            if let Some(observe) = context.observe && let Err(error) = observe(&mut writer, user).await {
                eprintln!("Post-commit invitation observer failed for user {user}: {error}");
            }
            StatusCode::NO_CONTENT.into_response()
        }
        Ok(None) => invalid_invitation(&context, &mut writer, &headers).await,
        Err(AcceptError::InvalidPassword(problem)) => validation_error(vec![password_issue(problem)]),
        Err(error) => {
            eprintln!("Invitation redemption failed: {error}");
            internal_error()
        }
    }
}

async fn invalid_invitation(context: &Context, connection: &mut PgConnection, headers: &HeaderMap) -> Response {
    let default = instance_language(connection).await.unwrap_or_default();
    let mut preferred = None;
    if let Some(encryption) = context.encryption.as_ref()
        && let Some(token) = bearer(headers)
        && let Ok(key) = encryption.auth_signing_key(connection).await
        && let Ok(verifier) = AccessAuthenticator::new(&key)
        && let Ok(Some(identity)) = verifier.authenticate_bearer(connection, token, AccessSurface::Http).await
    {
        preferred = preferred_language(connection, identity.user_id).await.ok().flatten();
    }
    let language = resolve_language(preferred.as_deref(), None, default);
    (
        StatusCode::BAD_REQUEST,
        Json(json!({"detail": t("user_api.errors.invitation_invalid", language, default)})),
    )
        .into_response()
}
