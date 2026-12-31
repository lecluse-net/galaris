mod accounts;
mod avatars;
mod bearer;
mod directory;
mod invitations;
mod lifecycle;
mod login;
mod mfa;
pub mod models;
mod password;
pub(crate) use password::random_token;
pub mod privileges;
#[cfg(test)]
#[path = "tests/support/session_reads.rs"]
mod session_reads;
mod sessions;
mod smtp;
pub(crate) mod team;
mod tokens;

use axum::{
    Json, Router,
    extract::{FromRequestParts, State},
    http::{HeaderMap, StatusCode, header, request::Parts},
    response::IntoResponse,
    routing::{get, put},
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;

pub(crate) use directory::{
    EmailOption, HUMAN_COLUMNS, Human, Manager, UserOption, get as get_by_id, active_email_options, active_ids,
    active_options, assignment_options, human_options, is_active, lock_active, lock_active_language,
    lock_active_many, lock_auth_version, lock_for_update, lock_manager_labels, lock_member_eligibility, manager_options, preferred_language,
    lock_reference, lock_requester_and_editor, profile, provider_owners,
};
pub(crate) use accounts::{AccountHooks, routes as account_routes};
pub(crate) use accounts::{
    lock_sharing as lock_account_sharing, lock_sharing_read, try_lock_sharing as try_lock_account_sharing,
};
pub(crate) use lifecycle::{UserAccessObserver, notify_access_changed};
pub(crate) use login::normalized_email;
pub(crate) use sessions::{
    live_session_fingerprint, live_session_profile, lock_live_session, lock_session_family,
    serve_retention as serve_session_retention,
};
pub(crate) use tokens::{lock_token, lock_token_by_hash, lock_token_fingerprint};

use crate::core::http::{ApiError, AppState, localized};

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
            return Err(Self::grant_unavailable());
        }
        Ok(())
    }

    fn grant_unavailable() -> ApiError {
        ApiError::new(StatusCode::FORBIDDEN, "The required privilege is no longer available")
    }

    /// Resolve scope extensions together with the primary authorization.
    /// Optional codes can widen scope only after a required code matched.
    pub(crate) async fn lock_grants(
        &self,
        db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        headers: &HeaderMap,
        required_any: &[&str],
        optional: &[&str],
    ) -> Result<std::collections::BTreeSet<String>, ApiError> {
        self.lock_identity(db, headers).await?;
        let codes = [required_any, optional].concat();
        let grants = crate::core::authorize::lock_granted_codes_in(db, self.user.id, self.role_id, &codes).await?;
        if !required_any.iter().any(|code| grants.contains(*code)) {
            return Err(Self::grant_unavailable());
        }
        Ok(grants)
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
        self.pin_web_row::<(i32,)>(database, headers, "id", exclusive).await.map(drop)
    }

    /// Fetch account-owned fields with the identity lock. A family must
    /// still be checked in a fresh statement after a possible lock wait.
    async fn pin_web_row<T>(
        &self,
        database: &mut sqlx::PgConnection,
        headers: &HeaderMap,
        columns: &'static str,
        exclusive: bool,
    ) -> Result<T, ApiError>
    where
        T: for<'r> FromRow<'r, sqlx::postgres::PgRow> + Send + Unpin,
    {
        self.require_web_session(headers)?;
        let lock = if exclusive { "FOR UPDATE" } else { "FOR SHARE" };
        let current: T = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {columns} FROM public.users WHERE id=$1 AND email=$2 AND auth_version=$3
             AND is_active AND NOT invitation_pending {lock}"
        )))
        .bind(self.user.id)
        .bind(&self.user.email)
        .bind(self.auth_version)
        .fetch_optional(&mut *database)
        .await?
        .ok_or_else(|| ApiError::unauthenticated(headers))?;
        if let Some(family) = &self.session_family {
            let active: bool = sqlx::query_scalar("SELECT EXISTS (SELECT FROM user_refresh_sessions WHERE user_id = $1 AND family_id = $2 AND revoked_at IS NULL AND expires_at > clock_timestamp())")
                .bind(self.user.id).bind(family).fetch_one(database).await?;
            if !active {
                return Err(ApiError::unauthenticated(headers));
            }
        }
        Ok(current)
    }
}

#[derive(Clone, Deserialize, Serialize, FromRow)]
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

impl FromRequestParts<AppState> for Actor {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        Self::from_headers(state, &parts.headers).await.map(|(actor, _)| actor)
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
        account_identity(state, &parts.headers).await.map(|(actor, _)| Self(actor))
    }
}

async fn account_identity(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<(Actor, Option<String>), ApiError> {
    match Actor::from_headers(state, headers).await {
        Err(error) if error.status() == StatusCode::UNAUTHORIZED => {
            let headers = account_language(state, None).await?;
            Err(ApiError::unauthenticated(&headers))
        }
        result => result,
    }
}

/// Only endpoints issuing another signed ticket or verifying MFA codes
/// retain the verification key for the rest of this HTTP operation.
struct SigningAccount(Actor, HeaderMap, String);

impl FromRequestParts<AppState> for SigningAccount {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let (actor, key) = account_identity(state, &parts.headers).await?;
        let headers = account_language(state, actor.user.language.as_deref()).await?;
        actor.require_web_session(&headers)?;
        Ok(Self(actor, headers, key.ok_or_else(ApiError::internal)?))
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
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(accounts::registration_policy(&state.pool).await?),
    ))
}

async fn help_dismissals(
    State(state): State<AppState>,
    account: WebAccount,
) -> Result<impl IntoResponse, ApiError> {
    let dismissed = account.help_keys(&state.pool).await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(dismissed)))
}
