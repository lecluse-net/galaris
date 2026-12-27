use std::{
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex},
    time::Instant,
};

use axum::{
    Extension, Form, Json, Router,
    extract::{
        ConnectInfo, DefaultBodyLimit, State,
        rejection::{FormRejection, JsonRejection},
    },
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::post,
};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::json;
use sqlx::{FromRow, PgConnection};

use super::{
    mfa::Factor,
    password,
    sessions::{self, SessionUser},
};
use crate::core::http::{ApiError, AppState, localized, rate_limit::Endpoint};

const DUMMY_HASH: &str = "$2b$12$LQv3c1yqBWVHxkd0LHAkCOYz6Ttx1YQqmfvViPAhY4kO4oN0tqUPS";
const RATE_REQUESTS: u64 = 10;

#[derive(Clone, Default)]
pub(super) struct LoginLimit(Arc<Mutex<Endpoint>>);

impl LoginLimit {
    fn admit(&self, ip: IpAddr, now: Instant) -> Result<Option<u64>, ApiError> {
        let mut entries = self.0.lock().map_err(|_| ApiError::internal())?;
        Ok(entries.admit(ip, now, RATE_REQUESTS))
    }

    pub(super) fn check(
        &self,
        headers: &HeaderMap,
        peer: SocketAddr,
        code: &str,
    ) -> Result<Option<Response>, ApiError> {
        // The production frontend replaces this header with the client IP and
        // the backend port is private. Requests without it use the socket peer.
        let ip = headers
            .get("x-forwarded-for")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<IpAddr>().ok())
            .unwrap_or(peer.ip());
        Ok(self.admit(ip, Instant::now())?.map(|retry| {
            coded_error(
                StatusCode::TOO_MANY_REQUESTS,
                code,
                localized(
                    headers,
                    [
                        "Too many requests. Try again later",
                        "Trop de requêtes. Réessayez plus tard",
                        "请求过多，请稍后重试",
                    ],
                ),
                Some(retry),
            )
        }))
    }
}

#[derive(Deserialize)]
struct Login {
    email: String,
    password: String,
    otp_code: Option<String>,
}

#[derive(Deserialize)]
struct FormLogin {
    username: String,
    password: String,
    grant_type: Option<String>,
    otp_code: Option<String>,
}

#[derive(FromRow)]
struct Account {
    #[sqlx(flatten)]
    user: SessionUser,
    invitation_pending: bool,
    hashed_password: String,
    failed_login_attempts: i32,
    locked_until: Option<DateTime<Utc>>,
    #[sqlx(flatten)]
    factor: Factor,
}

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/auth/login-json", post(login_json))
        .route("/api/auth/login", post(login_form))
        // Both extractors buffer unauthenticated input before checking credentials.
        .layer(DefaultBodyLimit::max(16 * 1024))
        .layer(Extension(LoginLimit::default()))
}

fn invalid_input() -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "Invalid login credentials format",
    )
}

pub(crate) fn normalized_email(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let raw = match raw.strip_suffix('>').and_then(|name| name.split_once('<')) {
        Some((label, address))
            if !label.contains(['<', '>']) && !label.contains(char::is_control) =>
        {
            address.trim()
        }
        _ => raw,
    };
    let (local, domain) = raw.rsplit_once('@')?;
    if local.is_empty()
        || local.starts_with('.')
        || local.ends_with('.')
        || local.contains("..")
        || !local.chars().all(|ch| {
            ch.is_alphanumeric()
                || "!#$%&'*+-/=?^_`{|}~.".contains(ch)
                || (!ch.is_ascii() && !ch.is_whitespace() && !ch.is_control())
        })
    {
        return None;
    }
    let url::Host::Domain(ascii) = url::Host::parse(domain).ok()? else {
        return None;
    };
    if !ascii.contains('.')
        || ascii.split('.').any(|label| {
            label.is_empty()
                || label.len() > 63
                || label.starts_with('-')
                || label.ends_with('-')
                || !label
                    .bytes()
                    .all(|ch| ch.is_ascii_alphanumeric() || ch == b'-')
        })
    {
        return None;
    }
    Some(format!("{local}@{}", domain.to_lowercase()))
}

async fn login_json(
    State(state): State<AppState>,
    Extension(limit): Extension<LoginLimit>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Result<Json<Login>, JsonRejection>,
) -> Result<Response, ApiError> {
    let Json(mut body) = body.map_err(|_| invalid_input())?;
    body.email = normalized_email(&body.email).ok_or_else(invalid_input)?;
    if body
        .otp_code
        .as_ref()
        .is_some_and(|code| !(6..=32).contains(&code.chars().count()))
    {
        return Err(invalid_input());
    }
    login(state, limit, peer, headers, body).await
}

async fn login_form(
    State(state): State<AppState>,
    Extension(limit): Extension<LoginLimit>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Result<Form<FormLogin>, FormRejection>,
) -> Result<Response, ApiError> {
    let Form(body) = body.map_err(|_| invalid_input())?;
    // The grant is optional for existing password clients, but this route
    // does not support exchanging any other OAuth2 grant for a session.
    if body
        .grant_type
        .as_deref()
        .is_some_and(|grant| !grant.is_empty() && grant != "password")
    {
        return Ok((
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({"detail": [{
                "loc": ["body", "grant_type"],
                "msg": "String should match pattern '^password$'",
                "type": "string_pattern_mismatch"
            }]})),
        )
            .into_response());
    }
    login(
        state,
        limit,
        peer,
        headers,
        Login {
            email: body.username,
            password: body.password,
            otp_code: body.otp_code,
        },
    )
    .await
}

fn coded_error(
    status: StatusCode,
    code: &str,
    message: &str,
    retry_after: Option<u64>,
) -> Response {
    let mut response = (
        status,
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({"detail": {"code": code, "message": message}})),
    )
        .into_response();
    if status == StatusCode::UNAUTHORIZED {
        response.headers_mut().insert(
            header::WWW_AUTHENTICATE,
            header::HeaderValue::from_static("Bearer"),
        );
    }
    if let Some(seconds) = retry_after {
        response
            .headers_mut()
            .insert(header::RETRY_AFTER, header::HeaderValue::from(seconds));
    }
    response
}

fn retry_seconds(failures: i32) -> Option<i64> {
    (failures >= 5).then(|| (30_i64 << (failures - 5).min(20)).min(3600))
}

async fn failure(db: &mut PgConnection, account: &Account) -> Result<(), sqlx::Error> {
    let failures = account.failed_login_attempts.saturating_add(1);
    let until =
        retry_seconds(failures).map(|seconds| Utc::now() + chrono::Duration::seconds(seconds));
    sqlx::query("UPDATE users SET failed_login_attempts=$2, locked_until=$3 WHERE id=$1")
        .bind(account.user.id)
        .bind(failures)
        .bind(until)
        .execute(db)
        .await?;
    Ok(())
}

async fn login(
    state: AppState,
    limit: LoginLimit,
    peer: SocketAddr,
    headers: HeaderMap,
    credentials: Login,
) -> Result<Response, ApiError> {
    sessions::assert_same_origin(&headers)?;
    if let Some(response) = limit.check(&headers, peer, "login_rate_limit")? {
        return Ok(response);
    }
    let language = super::account_language(&state, None).await?;
    let invalid = || {
        ApiError::new(
            StatusCode::UNAUTHORIZED,
            localized(
                &language,
                [
                    "Incorrect email or password",
                    "Adresse e-mail ou mot de passe incorrect",
                    "电子邮箱或密码错误",
                ],
            ),
        )
    };
    let key = sessions::signing_key(&state).await?;
    let mut tx = state.pool.begin().await?;
    let Some(mut account): Option<Account> = sqlx::query_as("SELECT id, email, display_name, auth_version, is_active, invitation_pending, hashed_password, failed_login_attempts, locked_until, totp_enabled, totp_secret_encrypted, totp_last_counter, recovery_code_hashes FROM users WHERE email=$1 FOR UPDATE")
        .bind(credentials.email).fetch_optional(&mut *tx).await? else {
        tx.rollback().await?;
        password::verify(&credentials.password, DUMMY_HASH).await?;
        return Err(invalid());
    };
    let now = Utc::now();
    let valid = password::verify(&credentials.password, &account.hashed_password).await?;
    if let Some(until) = account.locked_until.filter(|until| *until > now) {
        return Ok(coded_error(
            StatusCode::LOCKED,
            "account_locked",
            localized(
                &language,
                [
                    "Too many failed attempts. Try again later",
                    "Trop de tentatives ont échoué. Réessayez plus tard",
                    "失败次数过多，请稍后重试",
                ],
            ),
            Some((until - now).num_seconds().max(1) as u64),
        ));
    }
    if !valid {
        failure(&mut tx, &account).await?;
        tx.commit().await?;
        return Err(invalid());
    }
    if !account.user.is_active || account.invitation_pending {
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            localized(
                &language,
                [
                    "Your account has been disabled",
                    "Votre compte a été désactivé",
                    "您的账户已被停用",
                ],
            ),
        ));
    }
    if account.factor.totp_enabled {
        let Some(code) = credentials
            .otp_code
            .as_deref()
            .filter(|code| !code.is_empty())
        else {
            return Ok(coded_error(
                StatusCode::UNAUTHORIZED,
                "mfa_required",
                localized(
                    &language,
                    [
                        "Enter your authentication code",
                        "Saisissez votre code d’authentification",
                        "请输入身份验证码",
                    ],
                ),
                None,
            ));
        };
        let encryption = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
        if !account.factor.consume(encryption, &key, code)? {
            failure(&mut tx, &account).await?;
            tx.commit().await?;
            return Ok(coded_error(
                StatusCode::UNAUTHORIZED,
                "invalid_mfa_code",
                localized(
                    &language,
                    [
                        "Invalid or already used authentication code",
                        "Code d’authentification invalide ou déjà utilisé",
                        "身份验证码无效或已使用",
                    ],
                ),
                None,
            ));
        }
        account.factor.save(&mut tx, account.user.id).await?;
    }
    if account.failed_login_attempts != 0 || account.locked_until.is_some() {
        sqlx::query("UPDATE users SET failed_login_attempts=0, locked_until=NULL WHERE id=$1")
            .bind(account.user.id)
            .execute(&mut *tx)
            .await?;
    }
    sessions::start_session(&state, &headers, &account.user, &key, tx).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn oversized_login_payloads_are_rejected_before_credentials_are_checked() {
        crate::core::tls::install_default();
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://test:test@127.0.0.1/synthetic").unwrap();
        pool.close().await;
        let state = AppState {
            pool, encryption: None, secure_cookies: false,
            shutdown: tokio_util::sync::CancellationToken::new(),
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let app = routes().with_state(state).into_make_service_with_connect_info::<SocketAddr>();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let password = "x".repeat(16 * 1024);
        for (route, content_type, body) in [
            ("login-json", "application/json",
                json!({"email":"example@example.org","password":password}).to_string()),
            ("login", "application/x-www-form-urlencoded",
                format!("username=example%40example.org&password={password}")),
        ] {
            let result = client.post(format!("http://{address}/api/auth/{route}"))
                .header(header::CONTENT_TYPE, content_type)
                .body(body).send().await.unwrap();
            assert_eq!(result.status(), StatusCode::UNPROCESSABLE_ENTITY);
            assert!(result.text().await.unwrap().contains("Invalid login credentials format"));
        }
        server.abort();
    }

    #[test]
    fn accepts_complete_account_identifiers_and_separates_display_names() {
        let address = format!("{}@example.org", "x".repeat(256));
        assert_eq!(
            normalized_email(&format!("Example <{address}>")),
            Some(address)
        );
        assert!(normalized_email("Example\r\n<user@example.org>").is_none());
    }

    #[test]
    fn limits_bursts_without_persistently_locking_other_clients() {
        let limit = LoginLimit::default();
        let ip = IpAddr::from([192, 0, 2, 1]);
        let now = Instant::now();
        for _ in 0..10 {
            assert!(limit.admit(ip, now).unwrap().is_none());
        }
        assert_eq!(limit.admit(ip, now).unwrap(), Some(60));
        assert!(
            limit
                .admit(IpAddr::from([192, 0, 2, 2]), now)
                .unwrap()
                .is_none()
        );
        assert!(
            limit
                .admit(ip, now + crate::core::http::rate_limit::WINDOW)
                .unwrap()
                .is_none()
        );
        assert_eq!(
            (
                retry_seconds(4),
                retry_seconds(5),
                retry_seconds(6),
                retry_seconds(50)
            ),
            (None, Some(30), Some(60), Some(3600))
        );
    }
}
