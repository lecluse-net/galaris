//! Browser session transport. User owns the refresh family and token transactions.

use std::borrow::Cow;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::middleware;
use axum::response::{IntoResponse, Json, Response};
use axum::routing::post;
use galaris_authorize::role_privileges::{lock_role_for_renewal, selected_role_for_user};
use galaris_database::{PgConnection, PgPool, query};
use galaris_i18n::{Language, resolve_language, t};
use galaris_params::{ParamReadError, ParameterEncryption};
use galaris_user::{access::{AccessAuthenticator, AccessMethod, AccessSurface, IssuedRole,
    lock_bound_credential, preferred_language}, admin_directory};
use galaris_user::refresh_storage::{self, RefreshCredential, RefreshPolicy, RotationOutcome};
use serde::Serialize;

use crate::protected_routes::{bearer, instance_language};
use crate::readiness::{HttpError, security_headers};

const REFRESH_COOKIE: &str = "galaris_refresh";
const REFRESH_PATH: &str = "/api/auth";
pub(crate) const REFRESH_DAYS: u32 = 30;
pub(crate) const REFRESH_REUSE_SECONDS: u32 = 10;
pub(crate) const ACCESS_LIFETIME: Duration = Duration::from_secs(30 * 60);
const LOCALE_DEADLINE: Duration = Duration::from_secs(1);

#[derive(Clone)]
struct Context {
    reader: PgPool,
    writer: PgPool,
    encryption: Option<Arc<ParameterEncryption>>,
    secure_cookie: bool,
}

pub(crate) fn router(
    reader: PgPool,
    writer: PgPool,
    encryption: Option<Arc<ParameterEncryption>>,
) -> Router {
    Router::new()
        .route("/api/auth/refresh", post(refresh).fallback(method_not_allowed))
        .route("/api/auth/keep-alive", post(keep_alive).fallback(method_not_allowed))
        .route("/api/auth/logout", post(logout).fallback(method_not_allowed))
        .layer(middleware::map_response(security_headers))
        .with_state(Context {
            reader,
            writer,
            encryption,
            secure_cookie: secure_cookie(),
        })
}

pub(crate) fn secure_cookie() -> bool {
    std::env::var("APP_HOST")
        .ok()
        .is_some_and(|host| host.to_ascii_lowercase().starts_with("https://"))
}

async fn method_not_allowed() -> impl IntoResponse {
    (
        StatusCode::METHOD_NOT_ALLOWED,
        [(header::ALLOW, "POST")],
        Json(HttpError { detail: "Method Not Allowed" }),
    )
}

fn origin_allowed(headers: &HeaderMap) -> bool {
    let present = |name| headers.get(name).filter(|value| !value.is_empty());
    let (Some(origin), Some(host)) = (present(header::ORIGIN), present(header::HOST)) else {
        return true;
    };
    let (Ok(origin), Ok(host)) = (origin.to_str(), host.to_str()) else {
        return false;
    };
    // The existing check compares the unnormalized authority, not the scheme.
    // A network-path reference has an authority as well, even without a scheme.
    let origin = origin.split('#').next().unwrap_or(origin);
    let origin = if origin.starts_with("//") {
        Cow::Owned(format!("http:{origin}"))
    } else {
        Cow::Borrowed(origin)
    };
    origin.parse::<Uri>().ok().is_some_and(|uri| {
        uri.scheme().is_some() && uri.authority().is_some_and(|authority| authority.as_str() == host)
    })
}

fn cross_origin() -> Response {
    (
        StatusCode::FORBIDDEN,
        Json(HttpError { detail: "Cross-origin session request rejected" }),
    )
        .into_response()
}

pub(crate) fn refresh_cookie(headers: &HeaderMap) -> Option<Cow<'_, str>> {
    // Starlette selects the last matching cookie, including across header fields.
    headers.get_all(header::COOKIE).iter()
        .filter_map(|line| line.to_str().ok())
        .flat_map(|line| line.split(';'))
        .filter_map(|part| part.split_once('='))
        .filter(|(name, _)| name.trim() == REFRESH_COOKIE)
        .map(|(_, value)| unquote(value.trim()))
        .last()
        .filter(|value| !value.is_empty())
}

fn unquote(value: &str) -> Cow<'_, str> {
    let Some(quoted) = value.strip_prefix('"').and_then(|value| value.strip_suffix('"')) else {
        return Cow::Borrowed(value);
    };
    if !quoted.contains('\\') {
        return Cow::Borrowed(quoted);
    }
    // Match the existing quoted-cookie decoding of escaped characters and
    // three-digit octal bytes without touching unquoted opaque credentials.
    let mut decoded = String::with_capacity(quoted.len());
    let mut characters = quoted.chars();
    while let Some(character) = characters.next() {
        if character != '\\' {
            decoded.push(character);
            continue;
        }
        let Some(escaped) = characters.next() else {
            decoded.push('\\');
            break;
        };
        let mut octal = characters.clone();
        if let Some(first) = escaped.to_digit(8).filter(|digit| *digit < 4)
            && let Some(second) = octal.next().and_then(|digit| digit.to_digit(8))
            && let Some(third) = octal.next().and_then(|digit| digit.to_digit(8))
        {
            decoded.push(char::from((first * 64 + second * 8 + third) as u8));
            characters = octal;
        } else {
            decoded.push(escaped);
        }
    }
    Cow::Owned(decoded)
}

async fn refresh(State(context): State<Context>, headers: HeaderMap) -> Response {
    if !origin_allowed(&headers) {
        return cross_origin();
    }
    let Some(token) = refresh_cookie(&headers) else {
        let (language, default) = request_language(&context, Some(&headers)).await;
        return invalid_refresh(language, default);
    };
    refresh_credential(&context, &headers, &token)
        .await
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

async fn keep_alive(State(context): State<Context>, headers: HeaderMap) -> Response {
    renew_access(&context, &headers).await.unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

async fn renew_access(context: &Context, headers: &HeaderMap) -> Result<Response, ParamReadError> {
    let mut tx = context.writer.begin().await?;
    query("SET TRANSACTION ISOLATION LEVEL READ COMMITTED").execute(&mut *tx).await?;
    let Some(token) = bearer(headers) else { return renew_unauthorized(&mut tx).await; };
    let key = context.encryption.as_ref().ok_or(ParamReadError::InvalidEncryptionKey)?
        .auth_signing_key(&mut tx).await?;
    let verifier = AccessAuthenticator::new(&key).map_err(|_| ParamReadError::InvalidSecret)?;
    let Some(identity) = verifier.authenticate_bearer(&mut tx, token, AccessSurface::Http).await? else {
        return renew_unauthorized(&mut tx).await;
    };
    if !matches!(identity.method, AccessMethod::BrowserJwt { .. }) {
        let default = instance_language(&mut tx).await?;
        let preferred = preferred_language(&mut tx, identity.user_id).await?;
        let language = resolve_language(preferred.as_deref(), None, default);
        return Ok((StatusCode::FORBIDDEN, Json(HttpError {
            detail: t("user_api.errors.web_session_required", language, default),
        })).into_response());
    }
    if !lock_bound_credential(&mut tx, identity.user_id, identity.bound_credential()).await? {
        return renew_unauthorized(&mut tx).await;
    }
    let role = lock_role_for_renewal(&mut tx, identity.user_id, identity.role_id).await?;
    // A Bearer that expired while waiting for the account or role cannot be
    // extended by a refresh cookie. That separate credential is never read.
    if verifier.authenticate_bearer(&mut tx, token, AccessSurface::Http).await?.as_ref() != Some(&identity) {
        return renew_unauthorized(&mut tx).await;
    }
    let Some(account) = admin_directory::detail(&mut tx, identity.user_id).await? else {
        return renew_unauthorized(&mut tx).await;
    };
    let role = role.as_ref().map(|projection| IssuedRole {
        role_id: projection.role_id, role_code: &projection.role_code,
        role_name: projection.role_name.as_deref(), assignment_id: projection.assignment_id,
    });
    let access_token = verifier.issue_browser_renewal(&identity, account.display_name, role, ACCESS_LIFETIME)
        .map_err(|_| ParamReadError::InvalidSecret)?;
    tx.commit().await?;
    Ok(([(header::CACHE_CONTROL, "private, no-store")],
        Json(Token { access_token, token_type: "bearer" })).into_response())
}

async fn renew_unauthorized(db: &mut PgConnection) -> Result<Response, ParamReadError> {
    let language = instance_language(db).await?;
    Ok((StatusCode::UNAUTHORIZED, [(header::WWW_AUTHENTICATE, "Bearer")], Json(HttpError {
        detail: t("user_api.errors.not_authenticated", language, language),
    })).into_response())
}

async fn refresh_credential(
    context: &Context,
    headers: &HeaderMap,
    token: &str,
) -> Result<Response, ParamReadError> {
    let encryption = context.encryption.as_ref().ok_or(ParamReadError::InvalidEncryptionKey)?;
    let mut connection = context.writer.acquire().await?;
    let signing_key = encryption.auth_signing_key(&mut connection).await?;
    let verifier = AccessAuthenticator::new(&signing_key).map_err(|_| ParamReadError::InvalidSecret)?;
    let policy = RefreshPolicy::new(&signing_key, REFRESH_DAYS, REFRESH_REUSE_SECONDS)
        .map_err(|_| ParamReadError::InvalidSecret)?;
    // A failed rotation can revoke the family. Match the former request context
    // by observing a valid caller's locale before that mutation.
    let preferred = bearer_language(&mut connection, &verifier, headers).await;
    let user_agent = user_agent(headers);
    let outcome = refresh_storage::rotate(&mut connection, token, user_agent.as_deref(), &policy).await?;
    let credential = match outcome {
        RotationOutcome::Rotated(credential) | RotationOutcome::Reused(credential) => credential,
        rejected => {
            if matches!(rejected, RotationOutcome::Replay) {
                eprintln!("Revoked a browser session family after refresh-token replay");
            }
            let default = instance_language(&mut connection).await.unwrap_or_default();
            return Ok(invalid_refresh(resolve_language(preferred.as_deref(), None, default), default));
        }
    };
    // Rotation is already durable. A retry in the reuse window can recover the
    // same replacement if role projection or response delivery fails here.
    let requested = headers.get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .and_then(|value| verifier.requested_refresh_role(value.trim()));
    credential_response(&mut connection, &verifier, &credential, requested, context.secure_cookie).await
}

pub(crate) fn user_agent(headers: &HeaderMap) -> Option<String> {
    headers.get(header::USER_AGENT)
        .map(|value| value.as_bytes().iter().map(|byte| char::from(*byte)).collect())
}

pub(crate) async fn credential_response(
    connection: &mut PgConnection,
    verifier: &AccessAuthenticator,
    credential: &RefreshCredential,
    requested_role: Option<i32>,
    secure_cookie: bool,
) -> Result<Response, ParamReadError> {
    let role = selected_role_for_user(connection, credential.user.id, requested_role).await?;
    let role = role.as_ref().map(|role| IssuedRole {
        role_id: role.role_id,
        role_code: &role.role_code,
        role_name: role.role_name.as_deref(),
        assignment_id: role.assignment_id,
    });
    let access_token = verifier.issue_browser_access(&credential.user, &credential.family, role, ACCESS_LIFETIME)
        .map_err(|_| ParamReadError::InvalidSecret)?;
    let cookie = cookie_header(Some(&credential.token), secure_cookie)
        .map_err(|_| ParamReadError::InvalidSecret)?;
    Ok((
        [(header::SET_COOKIE, cookie)],
        Json(Token { access_token, token_type: "bearer" }),
    ).into_response())
}

async fn logout(State(context): State<Context>, headers: HeaderMap) -> Response {
    if !origin_allowed(&headers) {
        return cross_origin();
    }
    if let Some(token) = refresh_cookie(&headers) {
        let result = async {
            let mut connection = context.writer.acquire().await?;
            refresh_storage::revoke(&mut connection, &token).await
        }.await;
        if result.is_err() {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    }
    // The old route clears the user context before translating its response.
    let (language, default) = request_language(&context, None).await;
    let Ok(cookie) = cookie_header(None, context.secure_cookie) else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    (
        [(header::SET_COOKIE, cookie)],
        Json(Logout { message: t("user_api.logged_out", language, default) }),
    ).into_response()
}

async fn request_language(context: &Context, headers: Option<&HeaderMap>) -> (Language, Language) {
    tokio::time::timeout(LOCALE_DEADLINE, async {
        let mut connection = context.reader.acquire().await.ok()?;
        let default = instance_language(&mut connection).await.unwrap_or_default();
        let mut preferred = None;
        if let (Some(headers), Some(encryption)) = (headers, context.encryption.as_ref())
            && bearer(headers).is_some()
            && let Ok(key) = encryption.auth_signing_key(&mut connection).await
            && let Ok(verifier) = AccessAuthenticator::new(&key)
        {
            preferred = bearer_language(&mut connection, &verifier, headers).await;
        }
        Some((resolve_language(preferred.as_deref(), None, default), default))
    }).await.ok().flatten().unwrap_or_default()
}

async fn bearer_language(
    connection: &mut PgConnection,
    verifier: &AccessAuthenticator,
    headers: &HeaderMap,
) -> Option<String> {
    let identity = verifier.authenticate_bearer(connection, bearer(headers)?, AccessSurface::Http)
        .await.ok().flatten()?;
    preferred_language(connection, identity.user_id).await.ok().flatten()
}

fn invalid_refresh(language: Language, default: Language) -> Response {
    // The existing HTTP exception response does not send its injected
    // response's deletion cookie on authentication failure.
    (
        StatusCode::UNAUTHORIZED,
        Json(HttpError { detail: t("user_api.errors.invalid_or_expired_token", language, default) }),
    ).into_response()
}

fn cookie_header(token: Option<&str>, secure: bool) -> Result<HeaderValue, header::InvalidHeaderValue> {
    let secure = if secure { "; Secure" } else { "" };
    let value = match token {
        Some(token) => format!(
            "{REFRESH_COOKIE}={token}; HttpOnly; Max-Age={}; Path={REFRESH_PATH}; SameSite=lax{secure}",
            REFRESH_DAYS * 86_400,
        ),
        None => format!(
            "{REFRESH_COOKIE}=\"\"; expires={}; HttpOnly; Max-Age=0; Path={REFRESH_PATH}; SameSite=lax{secure}",
            httpdate::fmt_http_date(SystemTime::now()),
        ),
    };
    HeaderValue::from_str(&value)
}

#[derive(Serialize)]
struct Token {
    access_token: String,
    token_type: &'static str,
}

#[derive(Serialize)]
struct Logout {
    message: &'static str,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origin_guard_uses_the_raw_host_authority_not_the_scheme_or_forwarded_headers() {
        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, HeaderValue::from_static("Backend.example.test:8443"));
        headers.insert("x-forwarded-host", HeaderValue::from_static("foreign.example.test"));
        assert!(origin_allowed(&headers));
        for (origin, allowed) in [
            ("https://Backend.example.test:8443", true),
            ("http://Backend.example.test:8443", true),
            ("//Backend.example.test:8443/#fragment", true),
            ("https://backend.example.test:8443", false),
            ("https://Backend.example.test", false),
            ("https://foreign.example.test", false),
            ("Backend.example.test:8443", false),
            ("null", false),
        ] {
            headers.insert(header::ORIGIN, HeaderValue::from_static(origin));
            assert_eq!(origin_allowed(&headers), allowed, "{origin}");
        }
    }

    #[test]
    fn cookie_transport_selects_the_last_exact_cookie_and_decodes_quoted_legacy_values() {
        let mut headers = HeaderMap::new();
        headers.append(header::COOKIE, HeaderValue::from_static("galaris_refresh=prior; unrelated=test"));
        headers.append(
            header::COOKIE,
            HeaderValue::from_static(r#"galaris_refresh="expected\055token"; Galaris_Refresh=not-selected"#),
        );
        assert_eq!(refresh_cookie(&headers).as_deref(), Some("expected-token"));
        headers.append(header::COOKIE, HeaderValue::from_static(r#"galaris_refresh="""#));
        assert_eq!(refresh_cookie(&headers), None);
    }
}
