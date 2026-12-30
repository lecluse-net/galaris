use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::post,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{DateTime, Duration, Utc};
use hmac::{Hmac, Mac};
use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation, decode, encode};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::{FromRow, PgConnection, PgExecutor, PgPool, Postgres, Transaction};
use tokio_util::sync::CancellationToken;
use url::Url;

use super::{PROFILE_COLUMNS, Profile, SigningAccount, account_language, password::random_token};
use crate::core::{
    authorize::{self, RoleClaim},
    http::{ApiError, AppState, localized},
    params,
};

const COOKIE_NAME: &str = "galaris_refresh";
const SECONDS_IN_30_DAYS: u64 = 30 * 24 * 60 * 60;

/// Read a bearer subject and its optional browser family in the same snapshot.
/// A session-bound media grant carries a family and version but no email.
pub(super) async fn session_profile(
    db: impl PgExecutor<'_>,
    user: i32,
    version: i32,
    email: Option<&str>,
    family: Option<&str>,
) -> Result<Option<Profile>, sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {PROFILE_COLUMNS} FROM public.users
         WHERE users.id=$1 AND users.is_active AND NOT users.invitation_pending AND users.auth_version=$2
         AND ($3::text IS NULL OR users.email=$3)
         AND ($4::text IS NULL OR EXISTS(
             SELECT FROM public.user_refresh_sessions s WHERE s.user_id=users.id
             AND s.family_id=$4 AND s.revoked_at IS NULL AND s.expires_at>clock_timestamp()))"
    )))
    .bind(user)
    .bind(version)
    .bind(email)
    .bind(family)
    .fetch_optional(db)
    .await
}

pub(crate) async fn live_session_profile(
    db: impl PgExecutor<'_>,
    user: i32,
    auth_version: i32,
    family: &str,
) -> Result<Option<Profile>, sqlx::Error> {
    session_profile(db, user, auth_version, None, Some(family)).await
}

pub(crate) async fn lock_live_session(
    db: &mut PgConnection,
    user: i32,
    auth_version: i32,
    family: &str,
) -> Result<bool, sqlx::Error> {
    Ok(sqlx::query_scalar::<_, i32>(
        "SELECT u.id FROM public.users u JOIN public.user_refresh_sessions s ON s.user_id=u.id
         WHERE u.id=$1 AND u.is_active AND NOT u.invitation_pending AND u.auth_version=$2
         AND s.family_id=$3 AND s.revoked_at IS NULL AND s.expires_at>clock_timestamp()
         LIMIT 1 FOR SHARE OF u,s",
    )
    .bind(user)
    .bind(auth_version)
    .bind(family)
    .fetch_optional(db)
    .await?
    .is_some())
}

pub(crate) async fn lock_session_family(
    db: &mut PgConnection,
    user_id: i32,
    family: &str,
) -> Result<bool, sqlx::Error> {
    Ok(sqlx::query_scalar::<_, bool>(
        "SELECT true FROM public.user_refresh_sessions WHERE user_id=$1 AND family_id=$2
         AND revoked_at IS NULL AND expires_at>clock_timestamp() LIMIT 1 FOR SHARE",
    )
    .bind(user_id)
    .bind(family)
    .fetch_optional(db)
    .await?
    .is_some())
}

/// A deferred operation stores only a fingerprint. Its grant check already
/// holds the owner lock. Historical web credentials can omit the family.
pub(crate) async fn live_session_fingerprint(
    db: &mut PgConnection,
    user: i32,
    version: i32,
    family: Option<&str>,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.users u
         WHERE id=$1 AND auth_version=$2 AND u.is_active AND NOT invitation_pending
           AND ($3::text IS NULL OR EXISTS(
               SELECT FROM public.user_refresh_sessions s WHERE s.user_id=u.id AND s.revoked_at IS NULL
               AND s.expires_at>clock_timestamp() AND encode(sha256(convert_to(s.family_id,'UTF8')),'hex')=$3)))",
    )
    .bind(user)
    .bind(version)
    .bind(family)
    .fetch_one(db)
    .await
}

pub(crate) async fn serve_retention(pool: PgPool, shutdown: CancellationToken) {
    let mut ticks = tokio::time::interval(std::time::Duration::from_secs(3600));
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            () = shutdown.cancelled() => return,
            _ = ticks.tick() => {}
        }
        // All unexpired tokens, even revoked ancestors, still carry replay
        // evidence. Match Python's seven-day safety window after expiry.
        let prune = sqlx::query("WITH expired AS (
            SELECT id FROM user_refresh_sessions WHERE expires_at < statement_timestamp()-interval '7 days'
            ORDER BY expires_at,id LIMIT 500 FOR UPDATE SKIP LOCKED
        ) DELETE FROM user_refresh_sessions s USING expired e WHERE s.id=e.id").execute(&pool);
        tokio::select! {
            biased;
            () = shutdown.cancelled() => return,
            result = prune => if let Err(error) = result {
                // An unsynchronized test instance can expose its health probe
                // before installing the database tables.
                if error.as_database_error().and_then(|error| error.code()).as_deref() != Some("42P01") {
                    tracing::warn!(cause=%crate::core::dbadmin::DbAdminError::from(error), "Could not prune expired browser sessions");
                }
            }
        }
    }
}

#[derive(FromRow)]
struct Session {
    id: i32,
    user_id: i32,
    family_id: String,
    expires_at: DateTime<Utc>,
    revoked_at: Option<DateTime<Utc>>,
    user_agent: Option<String>,
}

#[derive(FromRow)]
pub(super) struct SessionUser {
    pub id: i32,
    pub email: String,
    pub display_name: Option<String>,
    pub auth_version: i32,
    pub is_active: bool,
}

#[derive(Serialize)]
struct AccessClaims<'a> {
    sub: &'a str,
    user_id: i32,
    display_name: Option<&'a str>,
    auth_version: i32,
    exp: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    session_family: Option<&'a str>,
    #[serde(flatten)]
    role: Option<RoleClaim>,
}

#[derive(Deserialize)]
struct PreviousRole {
    role_id: Option<i32>,
    #[serde(default)]
    iat: i64,
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/auth/logout", post(logout))
        .route("/api/auth/refresh", post(refresh))
        .route("/api/auth/keep-alive", post(keep_alive))
        .route("/api/authorize/switch-role", post(switch_role))
}

pub(super) fn assert_same_origin(headers: &HeaderMap) -> Result<(), ApiError> {
    let Some(origin) = headers.get(header::ORIGIN) else {
        return Ok(());
    };
    let host = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok());
    if let Some(raw) = origin.to_str().ok()
        && let Ok(origin) = Url::parse(raw)
    {
        let authority = raw
            .split_once("://")
            .map(|(_, rest)| rest.split(['/', '?', '#']).next().unwrap_or_default());
        if matches!(origin.scheme(), "http" | "https")
            && origin.host().is_some()
            && origin.username().is_empty()
            && origin.password().is_none()
            && authority == host
        {
            return Ok(());
        }
    }
    Err(ApiError::new(
        StatusCode::FORBIDDEN,
        "Cross-origin session request rejected",
    ))
}

fn refresh_cookie(headers: &HeaderMap) -> Option<&str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .find_map(|cookie| {
            let (name, value) = cookie.trim().split_once('=')?;
            (name == COOKIE_NAME && !value.is_empty()).then_some(value)
        })
}

fn set_cookie(
    response: &mut Response,
    state: &AppState,
    token: Option<&str>,
) -> Result<(), ApiError> {
    let secure = if state.secure_cookies { "; Secure" } else { "" };
    let max_age = if token.is_some() {
        SECONDS_IN_30_DAYS
    } else {
        0
    };
    let value = format!(
        "{COOKIE_NAME}={}; HttpOnly; Max-Age={max_age}; Path=/api/auth; SameSite=lax{secure}",
        token.unwrap_or_default()
    );
    response.headers_mut().insert(
        header::SET_COOKIE,
        header::HeaderValue::from_str(&value).map_err(|_| ApiError::internal())?,
    );
    Ok(())
}

pub(super) async fn signing_key(state: &AppState) -> Result<String, ApiError> {
    let encryption = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
    params::auth_key(&state.pool, encryption)
        .await
        .map_err(|error| {
            tracing::error!(%error, "Persistent signing key is not available");
            ApiError::internal()
        })
}

fn token_hash(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

async fn locked_user(
    connection: &mut PgConnection,
    hash: &str,
) -> Result<Option<SessionUser>, sqlx::Error> {
    sqlx::query_as("SELECT id, email, display_name, auth_version, is_active FROM users WHERE id = (SELECT user_id FROM user_refresh_sessions WHERE token_hash = $1) FOR UPDATE")
        .bind(hash).fetch_optional(connection).await
}

async fn revoke_family(connection: &mut PgConnection, family: &str) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE user_refresh_sessions SET revoked_at = clock_timestamp() WHERE family_id = $1 AND revoked_at IS NULL")
        .bind(family).execute(connection).await?;
    Ok(())
}

async fn logout(State(state): State<AppState>, headers: HeaderMap) -> Result<Response, ApiError> {
    assert_same_origin(&headers)?;
    let language = account_language(&state, None).await?;
    revoke_cookie(&state, &headers).await?;
    let mut response = Json(json!({"message": localized(&language, ["Logged out successfully", "Déconnexion réussie", "已成功退出登录"])})).into_response();
    set_cookie(&mut response, &state, None)?;
    Ok(response)
}

pub(super) async fn revoke_cookie(state: &AppState, headers: &HeaderMap) -> Result<(), ApiError> {
    if let Some(raw) = refresh_cookie(headers) {
        let hash = token_hash(raw);
        let mut transaction = state.pool.begin().await?;
        if locked_user(&mut transaction, &hash).await?.is_some() {
            let family: Option<String> = sqlx::query_scalar(
                "SELECT family_id FROM user_refresh_sessions WHERE token_hash = $1",
            )
            .bind(&hash)
            .fetch_optional(&mut *transaction)
            .await?;
            if let Some(family) = family {
                revoke_family(&mut transaction, &family).await?;
            }
        }
        transaction.commit().await?;
    }
    Ok(())
}

pub(super) async fn revoke_other_sessions(
    database: &mut PgConnection,
    user_id: i32,
    preserved_family: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE user_refresh_sessions SET revoked_at = clock_timestamp() WHERE user_id = $1 AND revoked_at IS NULL AND family_id IS DISTINCT FROM $2")
        .bind(user_id).bind(preserved_family).execute(database).await?;
    Ok(())
}

fn user_agent(headers: &HeaderMap) -> Option<String> {
    headers
        .get(header::USER_AGENT)
        .and_then(|value| value.to_str().ok())
        .filter(|value| !value.is_empty())
        .map(|value| value.chars().take(512).collect())
}

pub(super) async fn start_session(
    state: &AppState,
    headers: &HeaderMap,
    user: &SessionUser,
    key: &str,
    mut transaction: Transaction<'_, Postgres>,
) -> Result<Response, ApiError> {
    let replaced_owner: Option<i32> = if let Some(raw) = refresh_cookie(headers) {
        let previous: Option<(i32, String)> = sqlx::query_as(
            "SELECT user_id, family_id FROM user_refresh_sessions WHERE token_hash = $1",
        )
        .bind(token_hash(raw))
        .fetch_optional(&mut *transaction)
        .await?;
        if let Some((owner, family)) = previous {
            if owner == user.id {
                revoke_family(&mut transaction, &family).await?;
            }
            Some(owner)
        } else {
            None
        }
    } else {
        None
    };
    let token = random_token::<48>()?;
    let family = uuid::Uuid::new_v4().to_string();
    sqlx::query("INSERT INTO user_refresh_sessions (user_id, family_id, token_hash, expires_at, user_agent) VALUES ($1, $2, $3, $4, $5)")
        .bind(user.id).bind(&family).bind(token_hash(&token)).bind(Utc::now() + Duration::days(30))
        .bind(user_agent(headers)).execute(&mut *transaction).await?;
    let access = access_token(&mut *transaction, user, None, Some(&family), key).await?;
    let mut response = token_response(access);
    set_cookie(&mut response, state, Some(&token))?;
    transaction.commit().await?;
    // Account switches take the previous user's lock only after releasing the
    // new user's lock, so opposite switches cannot deadlock.
    if replaced_owner.is_some_and(|owner| owner != user.id) {
        revoke_cookie(state, headers).await?;
    }
    Ok(response)
}

fn replacement_token(old: &str, signing_key: &str) -> Result<String, ApiError> {
    let mut signer =
        Hmac::<Sha256>::new_from_slice(signing_key.as_bytes()).map_err(|_| ApiError::internal())?;
    signer.update(b"galaris-refresh:");
    signer.update(old.as_bytes());
    Ok(URL_SAFE_NO_PAD.encode(signer.finalize().into_bytes()))
}

async fn rotate(
    state: &AppState,
    old: &str,
    signing_key: &str,
    agent: Option<String>,
) -> Result<Option<(SessionUser, String, String)>, ApiError> {
    let hash = token_hash(old);
    let replacement = replacement_token(old, signing_key)?;
    let mut transaction = state.pool.begin().await?;
    let Some(user) = locked_user(&mut transaction, &hash).await? else {
        return Ok(None);
    };
    let session: Option<Session> = sqlx::query_as("SELECT id, user_id, family_id, expires_at, revoked_at, user_agent FROM user_refresh_sessions WHERE token_hash = $1 FOR UPDATE")
        .bind(&hash).fetch_optional(&mut *transaction).await?;
    let Some(session) = session else {
        return Ok(None);
    };
    let now = Utc::now();
    if session.expires_at <= now {
        sqlx::query(
            "UPDATE user_refresh_sessions SET revoked_at = $2 WHERE id = $1 AND revoked_at IS NULL",
        )
        .bind(session.id)
        .bind(now)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        return Ok(None);
    }
    if let Some(revoked) = session.revoked_at {
        let replacement_exists = user.is_active && now - revoked <= Duration::seconds(10)
            && sqlx::query_scalar::<_, bool>("SELECT EXISTS (SELECT FROM user_refresh_sessions WHERE token_hash = $1 AND family_id = $2 AND revoked_at IS NULL AND expires_at > $3)")
                .bind(token_hash(&replacement)).bind(&session.family_id).bind(now).fetch_one(&mut *transaction).await?;
        if replacement_exists {
            transaction.commit().await?;
            return Ok(Some((user, replacement, session.family_id)));
        }
        revoke_family(&mut transaction, &session.family_id).await?;
        transaction.commit().await?;
        return Ok(None);
    }
    if !user.is_active {
        revoke_family(&mut transaction, &session.family_id).await?;
        transaction.commit().await?;
        return Ok(None);
    }
    sqlx::query(
        "UPDATE user_refresh_sessions SET last_used_at = $2, revoked_at = $2 WHERE id = $1",
    )
    .bind(session.id)
    .bind(now)
    .execute(&mut *transaction)
    .await?;
    sqlx::query("INSERT INTO user_refresh_sessions (user_id, family_id, token_hash, expires_at, user_agent) VALUES ($1, $2, $3, $4, $5)")
        .bind(session.user_id).bind(&session.family_id).bind(token_hash(&replacement)).bind(now + Duration::days(30)).bind(agent.or(session.user_agent)).execute(&mut *transaction).await?;
    transaction.commit().await?;
    Ok(Some((user, replacement, session.family_id)))
}

async fn access_token(
    database: impl sqlx::PgExecutor<'_>,
    user: &SessionUser,
    role: Option<i32>,
    family: Option<&str>,
    key: &str,
) -> Result<String, ApiError> {
    let role = authorize::role_claim(database, user.id, role).await?;
    signed_access(user, role, family, key)
}

fn signed_access(
    user: &SessionUser,
    role: Option<RoleClaim>,
    family: Option<&str>,
    key: &str,
) -> Result<String, ApiError> {
    encode(
        &Header::new(Algorithm::HS256),
        &AccessClaims {
            sub: &user.email,
            user_id: user.id,
            auth_version: user.auth_version,
            display_name: user.display_name.as_deref(),
            exp: (Utc::now() + Duration::minutes(30)).timestamp(),
            session_family: family,
            role,
        },
        &EncodingKey::from_secret(key.as_bytes()).map_err(|_| ApiError::internal())?,
    )
    .map_err(|_| ApiError::internal())
}

fn token_response(access: String) -> Response {
    (
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({"access_token":access,"token_type":"bearer"})),
    )
        .into_response()
}

async fn refresh(State(state): State<AppState>, headers: HeaderMap) -> Result<Response, ApiError> {
    assert_same_origin(&headers)?;
    let key = signing_key(&state).await?;
    let rotation = match refresh_cookie(&headers) {
        Some(old) => rotate(&state, old, &key, user_agent(&headers)).await?,
        None => None,
    };
    let Some((user, token, family)) = rotation else {
        let language = account_language(&state, None).await?;
        let detail = localized(&language, [
            "Invalid or expired token", "Jeton invalide ou expiré", "令牌无效或已过期",
        ]);
        let mut response = (StatusCode::UNAUTHORIZED, Json(json!({"detail":detail}))).into_response();
        set_cookie(&mut response, &state, None)?;
        return Ok(response);
    };
    let mut validation = Validation::new(Algorithm::HS256);
    validation.validate_exp = false;
    validation.leeway = 0;
    validation.validate_nbf = true;
    validation.set_required_spec_claims(&[] as &[&str]);
    let role = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .and_then(|token| {
            decode::<PreviousRole>(
                token,
                &DecodingKey::from_secret(key.as_bytes()).ok()?,
                &validation,
            )
            .ok()
        })
        .filter(|token| token.claims.iat <= Utc::now().timestamp())
        .and_then(|token| token.claims.role_id);
    let access = access_token(&state.pool, &user, role, Some(&family), &key).await?;
    let mut response = token_response(access);
    set_cookie(&mut response, &state, Some(&token))?;
    Ok(response)
}

async fn keep_alive(
    State(state): State<AppState>,
    SigningAccount(actor, headers, key): SigningAccount,
) -> Result<Response, ApiError> {
    let mut tx = state.pool.begin().await?;
    actor.lock_web_session(&mut tx, &headers).await?;
    let user = SessionUser {
        id: actor.user.id,
        email: actor.user.email,
        display_name: actor.user.display_name,
        auth_version: actor.auth_version,
        is_active: true,
    };
    let token = access_token(
        &mut *tx,
        &user,
        actor.role_id,
        actor.session_family.as_deref(),
        &key,
    )
    .await?;
    tx.commit().await?;
    Ok(token_response(token))
}

#[derive(Deserialize)]
struct SwitchRole {
    role_id: i32,
}

async fn switch_role(
    State(state): State<AppState>,
    SigningAccount(actor, headers, key): SigningAccount,
    body: Result<Json<SwitchRole>, axum::extract::rejection::JsonRejection>,
) -> Result<Response, ApiError> {
    let SwitchRole { role_id } = super::accounts::input(body)?;
    let mut tx = state.pool.begin().await?;
    actor.lock_web_session(&mut tx, &headers).await?;
    let role = authorize::lock_role_claim(&mut tx, actor.user.id, role_id).await?
        .ok_or_else(|| ApiError::new(StatusCode::FORBIDDEN, localized(&headers,
            ["You do not have this role", "Ce rôle ne vous est pas attribué", "您没有此角色"])))?;
    let user = SessionUser {
        id: actor.user.id,
        email: actor.user.email,
        display_name: actor.user.display_name,
        auth_version: actor.auth_version,
        is_active: true,
    };
    let access = signed_access(&user, Some(role), actor.session_family.as_deref(), &key)?;
    tx.commit().await?;
    Ok(token_response(access))
}
