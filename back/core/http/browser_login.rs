//! Password login transport for the standalone server. User owns credentials and sessions.

use std::collections::HashMap;
use std::hash::Hash;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Bytes;
use axum::extract::{ConnectInfo, FromRequest, Multipart, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware;
use axum::response::{IntoResponse, Json, Response};
use axum::routing::post;
use galaris_database::PgPool;
use galaris_i18n::{resolve_language, t};
use galaris_params::ParameterEncryption;
use galaris_user::access::{AccessAuthenticator, AccessSurface, preferred_language};
use galaris_user::login::{LoginOutcome, LoginPolicy, LoginRequest, login};
use galaris_user::refresh_storage::RefreshPolicy;
use serde_json::{Map, Value, json};
use unicode_normalization::UnicodeNormalization;

use crate::browser_sessions::{
    REFRESH_DAYS, REFRESH_REUSE_SECONDS, credential_response, refresh_cookie, secure_cookie, user_agent,
};
use crate::protected_routes::{bearer, instance_language};
use crate::readiness::{HttpError, security_headers};

const RATE_WINDOW: Duration = Duration::from_secs(60);
const RATE_ATTEMPTS: u64 = 10;

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
enum LoginKind {
    Json,
    Form,
}

struct Window {
    started: Instant,
    attempts: u64,
}

pub(crate) struct RequestLimit<K>(Mutex<HashMap<(IpAddr, K, u64), Window>>);

impl<K> Default for RequestLimit<K> {
    fn default() -> Self { Self(Mutex::new(HashMap::new())) }
}

impl<K: Eq + Hash> RequestLimit<K> {
    pub(crate) fn admit(&self, peer: IpAddr, route: K, per_minute: u64, now: Instant) -> bool {
        let Ok(mut windows) = self.0.lock() else { return false };
        windows.retain(|_, window| now.saturating_duration_since(window.started) < RATE_WINDOW);
        let window = windows.entry((peer, route, per_minute)).or_insert(Window { started: now, attempts: 0 });
        if window.attempts >= per_minute {
            return false;
        }
        window.attempts += 1;
        true
    }
}

#[derive(Clone)]
struct Context {
    reader: PgPool,
    writer: PgPool,
    encryption: Option<Arc<ParameterEncryption>>,
    secure_cookie: bool,
    limit: Arc<RequestLimit<LoginKind>>,
}

pub(crate) fn router(reader: PgPool, writer: PgPool, encryption: Option<Arc<ParameterEncryption>>) -> Router {
    Router::new()
        .route("/api/auth/login-json", post(json_login).fallback(method_required))
        .route("/api/auth/login", post(form_login).fallback(method_required))
        .layer(middleware::map_response(security_headers))
        .with_state(Context { reader, writer, encryption, secure_cookie: secure_cookie(), limit: Arc::default() })
}

async fn method_required() -> impl IntoResponse {
    (
        StatusCode::METHOD_NOT_ALLOWED,
        [(header::ALLOW, "POST")],
        Json(HttpError { detail: "Method Not Allowed" }),
    )
}

async fn json_login(State(context): State<Context>, request: Request) -> Response {
    handle(context, LoginKind::Json, request).await
}

async fn form_login(State(context): State<Context>, request: Request) -> Response {
    handle(context, LoginKind::Form, request).await
}

pub(crate) fn internal_error() -> Response {
    (StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error").into_response()
}

struct Credentials {
    email: String,
    password: String,
    otp_code: Option<String>,
}

async fn handle(context: Context, kind: LoginKind, request: Request) -> Response {
    let Some(peer) = connection_peer(&request) else {
        return internal_error();
    };
    let headers = request.headers().clone();
    let raw = match body_fields(kind, request).await {
        Ok(raw) => raw,
        Err(response) => return response,
    };
    // SlowAPI checks this endpoint after parsing, before field validation and
    // password work. The native listener supplies the peer, not an arbitrary
    // header-specified client identity.
    if !context.limit.admit(peer, kind, RATE_ATTEMPTS, Instant::now()) {
        return rate_limited(RATE_ATTEMPTS);
    }
    let credentials = match validate_fields(kind, raw) {
        Ok(credentials) => credentials,
        Err(errors) => return validation_error(errors),
    };
    perform_login(&context, &headers, &credentials).await.unwrap_or_else(internal_error)
}

pub(crate) fn connection_peer(request: &Request) -> Option<IpAddr> {
    request.extensions().get::<ConnectInfo<SocketAddr>>().map(|ConnectInfo(peer)| peer.ip())
}

pub(crate) fn rate_limited(attempts: u64) -> Response {
    (StatusCode::TOO_MANY_REQUESTS, Json(json!({"error":format!("Rate limit exceeded: {attempts} per 1 minute")}))).into_response()
}

async fn perform_login(context: &Context, headers: &HeaderMap, credentials: &Credentials) -> Option<Response> {
    let encryption = context.encryption.as_ref()?;
    let mut reader = context.reader.acquire().await.ok()?;
    let signing_key = encryption.auth_signing_key(&mut reader).await.ok()?;
    let verifier = AccessAuthenticator::new(&signing_key).ok()?;
    let default = instance_language(&mut reader).await.unwrap_or_default();
    let preferred = if let Some(token) = bearer(headers)
        && let Ok(Some(identity)) = verifier.authenticate_bearer(&mut reader, token, AccessSurface::Http).await
    {
        preferred_language(&mut reader, identity.user_id).await.ok().flatten()
    } else {
        None
    };
    let language = resolve_language(preferred.as_deref(), None, default);
    drop(reader);

    let mut writer = context.writer.acquire().await.ok()?;
    let policy = LoginPolicy {
        refresh: RefreshPolicy::new(&signing_key, REFRESH_DAYS, REFRESH_REUSE_SECONDS).ok()?,
        lockout_threshold: 5,
        lockout_base_seconds: 30,
        lockout_max_seconds: 3_600,
    };
    let previous_cookie = refresh_cookie(headers);
    let user_agent = user_agent(headers);
    let outcome = login(&mut writer, LoginRequest {
        email: &credentials.email,
        password: &credentials.password,
        otp_code: credentials.otp_code.as_deref(),
        previous_cookie: previous_cookie.as_deref(),
        user_agent: user_agent.as_deref(),
    }, &policy, |encoded| encryption.decrypt_credential(encoded)).await.ok()?;
    Some(match outcome {
        LoginOutcome::Authenticated(credential) => {
            credential_response(&mut writer, &verifier, &credential, None, context.secure_cookie).await.ok()?
        }
        LoginOutcome::InvalidCredentials => unauthorized(json!(t("user_api.errors.incorrect_credentials", language, default))),
        LoginOutcome::Inactive => unauthorized(json!(t("user_api.errors.account_disabled", language, default))),
        LoginOutcome::MfaRequired => unauthorized(json!({
            "code":"mfa_required", "message":t("user_api.errors.mfa_required", language, default),
        })),
        LoginOutcome::InvalidMfaCode => unauthorized(json!({
            "code":"invalid_mfa_code", "message":t("user_api.errors.invalid_mfa_code", language, default),
        })),
        LoginOutcome::Locked { retry_after } => (
            StatusCode::LOCKED,
            [(header::RETRY_AFTER, retry_after.to_string())],
            Json(json!({"detail": {
                "code":"account_locked", "message":t("user_api.errors.account_locked", language, default),
            }})),
        ).into_response(),
    })
}

fn unauthorized(detail: Value) -> Response {
    (StatusCode::UNAUTHORIZED, [(header::WWW_AUTHENTICATE, "Bearer")], Json(json!({"detail": detail}))).into_response()
}

pub(crate) fn validation_error(errors: Vec<Value>) -> Response {
    (StatusCode::UNPROCESSABLE_ENTITY, Json(json!({"detail": errors}))).into_response()
}

pub(crate) fn issue(location: Value, kind: &str, message: impl Into<String>) -> Value {
    json!({"loc": location, "msg": message.into(), "type": kind})
}

fn invalid_body() -> Response {
    (StatusCode::BAD_REQUEST, Json(HttpError { detail: "There was an error parsing the body" })).into_response()
}

async fn body_fields(kind: LoginKind, request: Request) -> Result<Value, Response> {
    let content_type = request.headers().get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok()).unwrap_or_default()
        .split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
    if matches!(kind, LoginKind::Form) && content_type == "multipart/form-data" {
        let mut multipart = Multipart::from_request(request, &()).await.map_err(|_| invalid_body())?;
        let mut values = Map::new();
        while let Some(field) = multipart.next_field().await.map_err(|_| invalid_body())? {
            if let Some(name) = field.name().map(str::to_owned) {
                let value = if field.file_name().is_some() {
                    // A file submitted as a string is rejected, not read as a credential.
                    Value::Null
                } else {
                    Value::String(field.text().await.map_err(|_| invalid_body())?)
                };
                values.insert(name, value);
            }
        }
        return Ok(Value::Object(values));
    }
    let bytes = Bytes::from_request(request, &()).await.map_err(IntoResponse::into_response)?;
    match kind {
        LoginKind::Form => {
            let values = if content_type == "application/x-www-form-urlencoded" {
                form_urlencoded::parse(&bytes).map(|(key, value)| {
                    (key.into_owned(), Value::String(value.into_owned()))
                }).collect()
            } else {
                Map::new()
            };
            Ok(Value::Object(values))
        }
        LoginKind::Json if bytes.is_empty() => Ok(Value::Null),
        LoginKind::Json if content_type.is_empty() || content_type == "application/json"
            || content_type.starts_with("application/") && content_type.ends_with("+json") =>
        {
            let input = std::str::from_utf8(&bytes).map_err(|_| invalid_body())?;
            serde_json::from_str(input).map_err(|error| {
                // JSON parser diagnostics must not echo any submitted field.
                let line_offset: usize = input.split_inclusive('\n').take(error.line().saturating_sub(1)).map(str::len).sum();
                let offset = line_offset.saturating_add(error.column().saturating_sub(1));
                let offset = input.get(..offset).map(|prefix| prefix.chars().count()).unwrap_or(offset);
                validation_error(vec![issue(json!(["body",offset]), "json_invalid", "JSON decode error")])
            })
        }
        LoginKind::Json => Ok(Value::String(String::new())),
    }
}

pub(crate) async fn request_json(request: Request) -> Result<Value, Response> {
    body_fields(LoginKind::Json, request).await
}

pub(crate) fn value<'a>(object: &'a Map<String, Value>, field: &str, form: bool, required: bool, errors: &mut Vec<Value>) -> Option<&'a str> {
    match object.get(field) {
        Some(Value::String(text)) if !form || !text.is_empty() => Some(text),
        None | Some(Value::String(_)) => {
            if required {
                errors.push(issue(json!(["body", field]), "missing", "Field required"));
            }
            None
        }
        Some(Value::Null) if !required && !form => None,
        _ => {
            errors.push(issue(json!(["body",field]), "string_type", "Input should be a valid string"));
            None
        }
    }
}

pub(crate) fn request_object(raw: &Value) -> Result<&Map<String, Value>, Vec<Value>> {
    raw.as_object().ok_or_else(|| {
        let item = if raw.is_null() {
            issue(json!(["body"]), "missing", "Field required")
        } else {
            issue(json!(["body"]), "model_attributes_type", "Input should be a valid dictionary or object to extract fields from")
        };
        vec![item]
    })
}

fn validate_fields(kind: LoginKind, raw: Value) -> Result<Credentials, Vec<Value>> {
    let object = request_object(&raw)?;
    let form = matches!(kind, LoginKind::Form);
    let mut errors = Vec::new();
    if form && let Some(grant) = value(object, "grant_type", true, false, &mut errors) && grant != "password" {
        errors.push(issue(json!(["body","grant_type"]), "string_pattern_mismatch", "String should match pattern '^password$'"));
    }
    let email = match value(object, if form { "username" } else { "email" }, form, true, &mut errors) {
        Some(email) if form => Some(email.to_owned()),
        Some(email) => match normalize_email(email) {
            Ok(email) => Some(email),
            Err(message) => {
                errors.push(issue(json!(["body","email"]), "value_error", format!("value is not a valid email address: {message}")));
                None
            }
        },
        None => None,
    };
    let password = value(object, "password", form, true, &mut errors);
    if form {
        for field in ["scope", "client_id", "client_secret"] {
            value(object, field, true, false, &mut errors);
        }
    }
    let otp_code = value(object, "otp_code", form, false, &mut errors);
    if !form && let Some(code) = otp_code {
        let length = code.chars().count();
        if length < 6 {
            errors.push(issue(json!(["body","otp_code"]), "string_too_short", "String should have at least 6 characters"));
        } else if length > 32 {
            errors.push(issue(json!(["body","otp_code"]), "string_too_long", "String should have at most 32 characters"));
        }
    }
    if let (true, Some(email), Some(password)) = (errors.is_empty(), email, password) {
        return Ok(Credentials { email, password: password.into(), otp_code: otp_code.map(str::to_owned) });
    }
    Err(errors)
}

pub(crate) fn normalize_email(input: &str) -> Result<String, &'static str> {
    if input.chars().take(2049).count() > 2048 {
        return Err("Length must not exceed 2048 characters");
    }
    let input = input.trim();
    let address = input.strip_suffix('>').and_then(|value| value.rsplit_once('<'))
        .map_or(input, |(_, address)| address.trim());
    let (local, domain) = address.rsplit_once('@').ok_or("An email address must have an @-sign.")?;
    if local.is_empty() {
        return Err("There must be something before the @-sign.");
    }
    if domain.is_empty() {
        return Err("There must be something after the @-sign.");
    }
    if local.starts_with('"') {
        return Err("Quoting the part before the @-sign is not allowed here.");
    }
    if local.contains("..") || domain.contains("..") {
        return Err("An email address cannot have two periods in a row.");
    }
    if domain.ends_with('.') {
        return Err("An email address cannot end with a period.");
    }
    let ascii = idna::domain_to_ascii_strict(domain).map_err(|_| "The part after the @-sign is not valid.")?;
    let (_, tld) = ascii.rsplit_once('.').ok_or("The part after the @-sign is not valid. It should have a period.")?;
    if !tld.bytes().any(|character| character.is_ascii_alphabetic()) {
        return Err("The part after the @-sign is not valid. It is not within a valid top-level domain.");
    }
    if ["arpa", "invalid", "local", "localhost", "onion", "test"].contains(&tld) {
        return Err("The part after the @-sign is a special-use or reserved name that cannot be used with email.");
    }
    let mut local: String = local.nfc().collect();
    let options = email_address::Options::default().without_display_text().without_domain_literal().with_required_tld();
    email_address::EmailAddress::parse_with_options(&format!("{local}@{ascii}"), options)
        .map_err(|_| "The email address contains invalid syntax.")?;
    if ["abuse", "hostmaster", "info", "isoc", "list", "list-request", "majordomo", "noc", "postmaster", "security", "usenet", "uucp", "webmaster", "www"]
        .iter().any(|name| local.eq_ignore_ascii_case(name))
    {
        local.make_ascii_lowercase();
    }
    let (domain, status) = idna::domain_to_unicode(&ascii);
    status.map_err(|_| "The part after the @-sign is not valid.")?;
    Ok(format!("{local}@{domain}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_limit_is_per_peer_and_route_and_resets_after_one_minute() {
        let limit = RequestLimit::default();
        let starting = Instant::now();
        let peer = "127.0.0.1".parse().unwrap();
        for _ in 0..10 {
            assert!(limit.admit(peer, LoginKind::Json, RATE_ATTEMPTS, starting));
        }
        assert!(!limit.admit(peer, LoginKind::Json, RATE_ATTEMPTS, starting + Duration::from_secs(59)));
        assert!(limit.admit(peer, LoginKind::Form, RATE_ATTEMPTS, starting));
        assert!(limit.admit("::1".parse().unwrap(), LoginKind::Json, RATE_ATTEMPTS, starting));
        assert!(limit.admit(peer, LoginKind::Json, RATE_ATTEMPTS, starting + Duration::from_secs(60)));
    }

    #[test]
    fn login_validation_preserves_normalized_emails_and_redacts_values() {
        assert_eq!(normalize_email("Name <Postmaster@EXAMPLE.Com >").unwrap(), "postmaster@example.com");
        assert_eq!(normalize_email("e\u{301}@xn--mnchen-3ya.de").unwrap(), "é@münchen.de");
        assert!(normalize_email("synthetic@example.test").is_err());
        let invalid = validate_fields(LoginKind::Json, json!({"password":{"sensitive":"data"},"otp_code":"123"}));
        assert!(matches!(invalid, Err(errors) if errors.len() == 3 && !errors.iter().any(|error| error.as_object().unwrap().contains_key("input"))));
    }
}
