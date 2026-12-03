//! Public signup transport. User owns the transaction and the first-account decision.

use std::{future::Future, pin::Pin, sync::Arc, time::Instant};

use axum::{Router, extract::{Request, State}, http::{HeaderMap, StatusCode, header}, middleware, response::{IntoResponse, Json, Response}, routing::post};
use galaris_database::{PgConnection, PgPool};
use galaris_i18n::{Language, render_prompt, resolve_language, t};
use galaris_params::ParameterEncryption;
use galaris_user::{access::{AccessAuthenticator, AccessSurface, preferred_language}, registration::{self, PasswordProblem, RegistrationOperations, RegistrationOutcome, RegistrationProjection, RegistrationRequest}};
use serde_json::{Value, json};

use crate::browser_login::{RequestLimit, connection_peer, internal_error, issue, normalize_email, rate_limited, request_json, request_object, validation_error, value};
use crate::protected_routes::{bearer, deployment_encryption, instance_language};
use crate::readiness::security_headers;

/// Application effects that explicitly run only after the account and its grants have committed.
/// Failure messages are operator-facing and must not contain account data or credentials.
pub type RegistrationObserver = for<'a> fn(&'a mut PgConnection, i32) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>>;

#[derive(Clone)]
struct Context {
    reader: PgPool,
    writer: PgPool,
    encryption: Option<Arc<ParameterEncryption>>,
    projection: RegistrationProjection,
    observer: Option<RegistrationObserver>,
    rate: Arc<RequestLimit<()>>,
}

pub fn router(
    reader: PgPool,
    writer: PgPool,
    projection: RegistrationProjection,
    observer: Option<RegistrationObserver>,
) -> Router {
    Router::new()
        .route("/api/auth/register", post(register).fallback(method_required))
        .layer(middleware::map_response(security_headers))
        .with_state(Context {
            reader, writer, encryption: deployment_encryption(), projection, observer, rate: Arc::default(),
        })
}

async fn method_required() -> impl IntoResponse {
    (StatusCode::METHOD_NOT_ALLOWED, [(header::ALLOW, "POST")], Json(json!({"detail":"Method Not Allowed"})))
}

struct SignupFields<'a> {
    email: String,
    display_name: Option<&'a str>,
    language: Option<&'a str>,
    password: &'a str,
}

fn validate(raw: &Value) -> Result<SignupFields<'_>, Vec<Value>> {
    let fields = request_object(raw)?;
    let mut errors = Vec::new();
    let email = value(fields, "email", false, true, &mut errors).and_then(|email| {
        match normalize_email(email) {
            Ok(email) => Some(email),
            Err(message) => {
                errors.push(issue(json!(["body","email"]), "value_error", format!("value is not a valid email address: {message}")));
                None
            }
        }
    });
    let display_name = value(fields, "display_name", false, false, &mut errors);
    // Pydantic Literal emits the same error for an invalid string and for a non-string value.
    let language = match fields.get("language") {
        Some(Value::String(language)) if ["en", "fr", "zh"].contains(&language.as_str()) => Some(language.as_str()),
        None | Some(Value::Null) => None,
        _ => {
            errors.push(issue(json!(["body","language"]), "literal_error", "Input should be 'en', 'fr' or 'zh'"));
            None
        }
    };
    let password = value(fields, "password", false, true, &mut errors);
    if let Some(password) = password && let Err(problem) = registration::validate_password(password) {
        errors.push(password_issue(problem));
    }
    if errors.is_empty() && let (Some(email), Some(password)) = (email, password) {
        return Ok(SignupFields { email, display_name, language, password });
    }
    Err(errors)
}

pub(crate) fn password_issue(problem: PasswordProblem) -> Value {
    let (kind, message) = match problem {
        PasswordProblem::Short => ("string_too_short", "String should have at least 12 characters"),
        PasswordProblem::Long => ("string_too_long", "String should have at most 72 characters"),
        PasswordProblem::Utf8Length => ("value_error", "Value error, Password must not exceed 72 UTF-8 bytes"),
        PasswordProblem::Predictable => ("value_error", "Value error, Choose a less predictable password"),
    };
    issue(json!(["body","password"]), kind, message)
}

async fn register(State(context): State<Context>, request: Request) -> Response {
    let Some(peer) = connection_peer(&request) else { return internal_error() };
    let headers = request.headers().clone();
    let raw = match request_json(request).await {
        Ok(raw) => raw,
        Err(response) => return response,
    };
    let Ok(mut reader) = context.reader.acquire().await else { return internal_error() };
    let Ok(rate) = galaris_params::http_rate_limit_per_minute(&mut reader).await else { return internal_error() };
    drop(reader);
    if !context.rate.admit(peer, (), rate, Instant::now()) {
        return rate_limited(rate);
    }
    let signup = match validate(&raw) {
        Ok(signup) => signup,
        Err(errors) => return validation_error(errors),
    };
    let Ok(mut writer) = context.writer.acquire().await else { return internal_error() };
    let result = registration::create(&mut writer, RegistrationRequest {
        email: &signup.email,
        password: signup.password,
        display_name: signup.display_name,
        language: signup.language,
    }, &RegistrationOperations {
        public_registration_enabled: |connection| Box::pin(galaris_params::registration_enabled(connection)),
        assign_initial_administrator: |connection, user_id| Box::pin(
            galaris_authorize::bootstrap_assignment::assign_initial_administrator(connection, user_id),
        ),
        project_new_account: context.projection,
    }).await;
    match result {
        Ok(RegistrationOutcome::Created(user)) => {
            if let Some(observer) = context.observer && let Err(error) = observer(&mut writer, user.id).await {
                // Registration is already committed, as it was before post-commit observers ran in the hybrid server.
                eprintln!("Post-commit account observer failed for user {}: {error}", user.id);
            }
            // Account creation does not issue a cookie or access token. The existing
            // browser follows this response with an ordinary password login.
            (StatusCode::CREATED, Json(user)).into_response()
        }
        Ok(RegistrationOutcome::Closed) => {
            let (language, default) = response_language(&context, &mut writer, &headers).await;
            (StatusCode::FORBIDDEN, Json(json!({"detail": t("user_api.errors.registration_closed", language, default)}))).into_response()
        }
        Ok(RegistrationOutcome::EmailRegistered) => {
            let (language, default) = response_language(&context, &mut writer, &headers).await;
            let message = render_prompt(t("user_api.errors.email_registered", language, default), &[], &[("email", Some(&signup.email))]);
            (StatusCode::BAD_REQUEST, Json(json!({"detail": message}))).into_response()
        }
        Err(registration::RegistrationError::InvalidPassword(problem)) => validation_error(vec![password_issue(problem)]),
        Err(error) => {
            eprintln!("Public signup failed: {error}");
            internal_error()
        }
    }
}

async fn response_language(context: &Context, connection: &mut PgConnection, headers: &HeaderMap) -> (Language, Language) {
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
    (resolve_language(preferred.as_deref(), None, default), default)
}
