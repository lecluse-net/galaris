mod accounts;
mod avatars;
mod invitations;
mod lifecycle;
mod login;
mod mfa;
pub mod models;
mod password;
pub(crate) use password::random_token;
pub mod privileges;
#[cfg(test)]
mod session_reads;
mod sessions;
mod smtp;
mod tokens;

use axum::{
    Json, Router,
    extract::{FromRequestParts, Path, State},
    http::{HeaderMap, StatusCode, header, request::Parts},
    response::{IntoResponse, Response},
    routing::{get, put},
};
use chrono::{DateTime, Utc};
use jsonwebtoken::{Algorithm, DecodingKey, Validation, decode};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::FromRow;
use uuid::Uuid;

pub(crate) use accounts::profile;
pub(crate) use accounts::{AccountHooks, routes as account_routes};
pub(crate) use accounts::{
    lock_sharing as lock_account_sharing, try_lock_sharing as try_lock_account_sharing,
};
pub(crate) use lifecycle::{UserAccessObserver, notify_access_changed};
pub(crate) use login::normalized_email;
pub(crate) use sessions::serve_retention as serve_session_retention;

use crate::core::{
    http::{ApiError, AppState, localized},
    params,
};

pub struct Actor {
    pub user: Profile,
    pub role_id: Option<i32>,
    pub web_session: bool,
    pub session_family: Option<String>,
    pub auth_version: i32,
    pub(crate) api_token_label: Option<String>,
    // Keep the authenticated token identity when an extractor replaces request
    // headers with the localized response context. Never forward the bearer.
    pub(crate) api_token_hash: Option<String>,
}

impl Actor {
    /// Pin the current web session or API token and role for a privileged write.
    pub(crate) async fn lock_grant(
        &self,
        db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        headers: &HeaderMap,
        privileges: &[&str],
    ) -> Result<(), ApiError> {
        self.lock_identity(db, headers).await?;
        if !crate::core::authorize::lock_any(db, self.user.id, self.role_id, privileges).await? {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "The required privilege is no longer available",
            ));
        }
        Ok(())
    }

    /// Revalidate the caller of a personal operation after a queue wait.
    pub(crate) async fn lock_identity(
        &self,
        db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        headers: &HeaderMap,
    ) -> Result<(), ApiError> {
        if self.web_session {
            self.lock_web_session(db, headers).await?;
        } else {
            let hash = self
                .api_token_hash
                .as_deref()
                .ok_or_else(|| ApiError::unauthenticated(headers))?;
            let live: Option<i32> = sqlx::query_scalar(
                "SELECT u.id FROM public.users u JOIN public.user_tokens t ON t.user_id=u.id
             WHERE u.id=$1 AND u.is_active AND NOT u.invitation_pending AND t.enabled AND t.token_hash=$2
             FOR SHARE OF u,t",
            )
            .bind(self.user.id)
            .bind(hash)
            .fetch_optional(&mut **db)
            .await?;
            if live.is_none() {
                return Err(ApiError::unauthenticated(headers));
            }
        }
        Ok(())
    }

    /// Pin a principal for an operation that never changes their account.
    /// A shared lock blocks logout, rotation and credential changes while
    /// allowing other domains to verify the same active user.
    pub(crate) async fn lock_shared_identity(
        &self,
        db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        headers: &HeaderMap,
    ) -> Result<(), ApiError> {
        if self.web_session {
            self.pin_web_session(db, headers, false).await
        } else {
            self.lock_identity(db, headers).await
        }
    }

    pub(crate) fn require_web_session(&self, headers: &HeaderMap) -> Result<(), ApiError> {
        if self.web_session {
            return Ok(());
        }
        Err(Self::web_session_required(headers))
    }

    pub(crate) fn require_active_web_session(&self, headers: &HeaderMap) -> Result<(), ApiError> {
        self.require_web_session(headers)?;
        if self.session_family.is_none() {
            return Err(Self::web_session_required(headers));
        }
        Ok(())
    }

    fn web_session_required(headers: &HeaderMap) -> ApiError {
        ApiError::new(
            StatusCode::FORBIDDEN,
            localized(
                headers,
                [
                    "Sign in to the web application to perform this action. API tokens are not accepted.",
                    "Connectez-vous à l’application web pour effectuer cette action. Les jetons API ne sont pas acceptés.",
                    "请登录 Web 应用后执行此操作。此操作不接受 API 令牌。",
                ],
            ),
        )
    }

    /// Revalidate a browser principal under the same owner lock as refresh,
    /// logout and credential changes before making an account mutation.
    pub(crate) async fn lock_web_session(
        &self,
        database: &mut sqlx::PgConnection,
        headers: &HeaderMap,
    ) -> Result<(), ApiError> {
        self.pin_web_session(database, headers, true).await
    }

    async fn pin_web_session(
        &self,
        database: &mut sqlx::PgConnection,
        headers: &HeaderMap,
        exclusive: bool,
    ) -> Result<(), ApiError> {
        self.require_web_session(headers)?;
        let lock = if exclusive { "FOR UPDATE" } else { "FOR SHARE" };
        let current: Option<i32> = sqlx::query_scalar(&format!(
            "SELECT id FROM users WHERE id=$1 AND email=$2 AND auth_version=$3
             AND is_active AND NOT invitation_pending {lock}"
        ))
        .bind(self.user.id)
        .bind(&self.user.email)
        .bind(self.auth_version)
        .fetch_optional(&mut *database)
        .await?;
        if current.is_none() {
            return Err(ApiError::unauthenticated(headers));
        }
        if let Some(family) = &self.session_family {
            let active: bool = sqlx::query_scalar("SELECT EXISTS (SELECT FROM user_refresh_sessions WHERE user_id = $1 AND family_id = $2 AND revoked_at IS NULL AND expires_at > clock_timestamp())")
                .bind(self.user.id).bind(family).fetch_one(database).await?;
            if !active {
                return Err(ApiError::unauthenticated(headers));
            }
        }
        Ok(())
    }
}

#[derive(Deserialize, Serialize, FromRow)]
pub struct Profile {
    pub id: i32,
    pub email: String,
    pub display_name: Option<String>,
    pub language: Option<String>,
    pub document_open_mode: String,
    pub document_library_mode: String,
    pub is_active: bool,
    pub invitation_pending: bool,
    pub avatar_url: Option<String>,
    #[serde(serialize_with = "crate::core::http::timestamp")]
    pub created_at: DateTime<Utc>,
}

pub(crate) const PROFILE_COLUMNS: &str = "users.id, users.email, users.display_name, users.language, users.document_open_mode, users.document_library_mode, users.is_active, users.invitation_pending, CASE WHEN users.avatar_key IS NOT NULL AND users.avatar_mime_type IS NOT NULL THEN '/api/auth/avatars/' || users.avatar_key::text END AS avatar_url, users.created_at";

#[derive(FromRow)]
struct ApiTokenPrincipal {
    #[sqlx(flatten)]
    user: Profile,
    api_token_label: String,
}

#[derive(Deserialize)]
struct Claims {
    sub: String,
    user_id: i32,
    exp: i64,
    #[serde(default)]
    iat: i64,
    #[serde(default)]
    auth_version: i32,
    role_id: Option<i32>,
    session_family: Option<String>,
}

impl FromRequestParts<AppState> for Actor {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let headers = &parts.headers;
        let token = headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer "))
            .filter(|value| !value.is_empty())
            .ok_or_else(|| ApiError::unauthenticated(headers))?;
        Self::authenticate(state, headers, token).await
    }
}

impl Actor {
    /// Resolve a bearer credential using the same account, API-token and
    /// browser-family rules for REST and Socket.IO.
    pub(crate) async fn authenticate(
        state: &AppState,
        headers: &HeaderMap,
        token: &str,
    ) -> Result<Self, ApiError> {
        // A managed-runtime MCP credential can never identify a user session.
        if token.starts_with("mcp_") {
            return Err(ApiError::unauthenticated(headers));
        }
        let mut validation = Validation::new(Algorithm::HS256);
        validation.leeway = 0;
        validation.validate_nbf = true;
        let claims = if token.starts_with("ut_") {
            None
        } else {
            let encryption = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
            let key = params::auth_key(&state.pool, encryption)
                .await
                .map_err(|error| {
                    tracing::error!(%error, "Persistent signing key is not available");
                    ApiError::internal()
                })?;
            decode::<Claims>(
                token,
                &DecodingKey::from_secret(key.as_bytes()),
                &validation,
            )
            .ok()
            .map(|value| value.claims)
        };

        if let Some(claims) = claims {
            // PyJWT accepts historical tickets without iat, and treats exp as
            // an exclusive bound even in the current whole second.
            let now = Utc::now().timestamp();
            if claims.iat > now || claims.exp <= now {
                return Err(ApiError::unauthenticated(headers));
            }
            let query = format!(
                "SELECT {PROFILE_COLUMNS} FROM users WHERE id = $1 AND email = $2 AND auth_version = $3 AND is_active AND NOT invitation_pending AND ($4::text IS NULL OR EXISTS (SELECT FROM user_refresh_sessions WHERE user_id = users.id AND family_id = $4 AND revoked_at IS NULL AND expires_at > now()))"
            );
            let profile: Option<Profile> = sqlx::query_as(&query)
                .bind(claims.user_id)
                .bind(&claims.sub)
                .bind(claims.auth_version)
                .bind(&claims.session_family)
                .fetch_optional(&state.pool)
                .await?;
            let user = profile.ok_or_else(|| ApiError::unauthenticated(headers))?;
            return Ok(Self {
                user,
                role_id: claims.role_id,
                web_session: true,
                session_family: claims.session_family,
                auth_version: claims.auth_version,
                api_token_label: None,
                api_token_hash: None,
            });
        }
        let hash = hex::encode(Sha256::digest(token.as_bytes()));
        let query = format!(
            "SELECT {PROFILE_COLUMNS}, COALESCE(user_tokens.label, '') AS api_token_label
             FROM users JOIN user_tokens ON user_tokens.user_id = users.id
             WHERE users.is_active AND NOT users.invitation_pending AND user_tokens.enabled AND user_tokens.token_hash = $1"
        );
        let principal: ApiTokenPrincipal = sqlx::query_as(&query)
            .bind(&hash)
            .fetch_optional(&state.pool)
            .await?
            .ok_or_else(|| ApiError::unauthenticated(headers))?;
        Ok(Self {
            user: principal.user,
            role_id: None,
            web_session: false,
            session_family: None,
            auth_version: 0,
            api_token_label: Some(principal.api_token_label),
            api_token_hash: Some(hash),
        })
    }
}

#[derive(Serialize)]
struct RegistrationStatus {
    registration_open: bool,
    initial_admin_required: bool,
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/auth/me", get(me))
        .route("/api/auth/me/help-dismissals", get(help_dismissals))
        .route(
            "/api/auth/me/help-dismissals/{key}",
            put(accounts::dismiss_help),
        )
        .route("/api/auth/registration-status", get(registration_status))
        .route("/api/auth/avatars/{key}", get(avatar))
        .merge(avatars::routes())
        .merge(tokens::routes())
        .merge(sessions::routes())
        .merge(login::routes())
        .merge(mfa::routes())
}

// Session endpoints localize authentication failures in the instance language.
// Once authenticated, the account preference governs authorization errors.
pub(crate) struct AccountActor(pub(crate) Actor);

impl FromRequestParts<AppState> for AccountActor {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        match Actor::from_request_parts(parts, state).await {
            Ok(actor) => Ok(Self(actor)),
            Err(error) if error.status() == StatusCode::UNAUTHORIZED => {
                let headers = account_language(state, None).await?;
                Err(ApiError::unauthenticated(&headers))
            }
            Err(error) => Err(error),
        }
    }
}

// A user's API token may read the profile but cannot mutate credentials or
// preferences. Reject it before parsing the request body or accessing records.
pub(crate) struct WebAccount(pub(crate) Actor, pub(crate) HeaderMap);

pub(crate) struct LocalizedAccount(pub(crate) Actor, pub(crate) HeaderMap);

impl FromRequestParts<AppState> for LocalizedAccount {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let AccountActor(actor) = AccountActor::from_request_parts(parts, state).await?;
        let headers = account_language(state, actor.user.language.as_deref()).await?;
        Ok(Self(actor, headers))
    }
}

impl FromRequestParts<AppState> for WebAccount {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let LocalizedAccount(actor, headers) =
            LocalizedAccount::from_request_parts(parts, state).await?;
        actor.require_web_session(&headers)?;
        Ok(Self(actor, headers))
    }
}

pub(crate) async fn account_language(
    state: &AppState,
    preference: Option<&str>,
) -> Result<HeaderMap, ApiError> {
    let language = accounts::message_language(&state.pool, preference).await?;
    let mut headers = HeaderMap::new();
    headers.insert(
        header::ACCEPT_LANGUAGE,
        header::HeaderValue::from_static(language.code()),
    );
    Ok(headers)
}

async fn me(AccountActor(actor): AccountActor) -> Json<Profile> {
    Json(actor.user)
}

async fn registration_status(State(state): State<AppState>) -> Result<impl IntoResponse, ApiError> {
    let initial_admin_required =
        !sqlx::query_scalar::<_, bool>("SELECT EXISTS (SELECT FROM users)")
            .fetch_one(&state.pool)
            .await?;
    let registration_open = initial_admin_required || accounts::public_signup(&state.pool).await?;
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(RegistrationStatus {
            registration_open,
            initial_admin_required,
        }),
    ))
}

async fn avatar(
    State(state): State<AppState>,
    Path(key): Path<String>,
    actor: Result<Actor, ApiError>,
) -> Result<Response, ApiError> {
    let key = Uuid::parse_str(&key)
        .map_err(|_| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid avatar UUID"))?;
    let found: Option<(Vec<u8>, String)> = sqlx::query_as("SELECT avatar, avatar_mime_type FROM users WHERE avatar_key = $1 AND avatar IS NOT NULL AND avatar_mime_type IS NOT NULL")
        .bind(key).fetch_optional(&state.pool).await?;
    let Some((data, content_type)) = found else {
        let preference = actor
            .as_ref()
            .ok()
            .and_then(|actor| actor.user.language.as_deref());
        let headers = account_language(&state, preference).await?;
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            localized(
                &headers,
                ["Avatar not found", "Avatar introuvable", "未找到头像"],
            ),
        ));
    };
    let content_type =
        header::HeaderValue::from_str(&content_type).map_err(|_| ApiError::internal())?;
    let mut response = data.into_response();
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, content_type);
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("public, max-age=31536000, immutable"),
    );
    Ok(response)
}

async fn help_dismissals(
    State(state): State<AppState>,
    WebAccount(actor, _): WebAccount,
) -> Result<impl IntoResponse, ApiError> {
    let dismissed: Vec<String> = sqlx::query_scalar(
        "SELECT help_key FROM user_help_dismissals WHERE user_id = $1 ORDER BY help_key",
    )
    .bind(actor.user.id)
    .fetch_all(&state.pool)
    .await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(dismissed)))
}
