use std::net::SocketAddr;

use axum::{
    Extension, Json, Router,
    extract::{ConnectInfo, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use url::Url;

use super::{
    accounts::{self, AccountHooks, Language},
    login::LoginLimit,
    password, sessions,
    smtp::Transport,
};
use crate::core::{
    http::{ApiError, AppState, localized},
};

pub struct Delivery {
    smtp: Transport,
    page: String,
}

pub struct Invitation {
    email: String,
    language: Option<String>,
    token: String,
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/auth/invitations/accept", post(accept))
        .layer(Extension(LoginLimit::default()))
}

impl Delivery {
    pub async fn load(state: &AppState) -> Result<Option<Self>, ApiError> {
        let host = std::env::var("APP_HOST").unwrap_or_else(|_| "http://localhost:8484".into());
        let host = host.trim().trim_end_matches('/');
        let Ok(url) = Url::parse(host) else {
            return Ok(None);
        };
        let dev = std::env::var("APP_ENV").as_deref() == Ok("dev");
        if !(url.scheme() == "https" || (dev && url.scheme() == "http"))
            || url.host().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Ok(None);
        }
        Ok(Transport::load(state).await?.map(|smtp| Self {
            smtp,
            page: format!("{host}/user/invitation"),
        }))
    }

    pub async fn send(self, invitation: Invitation, fallback: Language) -> bool {
        let url = format!("{}#{}", self.page, invitation.token);
        let language = Language::preference(invitation.language.as_deref()).unwrap_or(fallback);
        let (subject, body) = match language {
            Language::Fr => (
                "Vous êtes invité à rejoindre Galaris",
                format!(
                    "Ouvrez ce lien pour choisir votre mot de passe et activer votre compte :\n\n{url}\n\nCe lien expire après 24 heures et ne peut être utilisé qu’une fois."
                ),
            ),
            Language::Zh => (
                "您受邀加入 Galaris",
                format!(
                    "打开此链接设置密码并激活账户：\n\n{url}\n\n链接在 24 小时后过期，且只能使用一次。"
                ),
            ),
            Language::En => (
                "You’re invited to Galaris",
                format!(
                    "Open this link to choose your password and activate your account:\n\n{url}\n\nThe link expires after 24 hours and can only be used once."
                ),
            ),
        };
        self.smtp.send(invitation.email, subject, body).await
    }
}

fn digest(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

pub async fn issue(db: &mut PgConnection, id: i32) -> Result<Invitation, ApiError> {
    let token = password::random_token::<32>()?;
    let account: Option<(String, Option<String>)> = sqlx::query_as(
        "UPDATE public.users SET invitation_digest=$2,invitation_expires_at=clock_timestamp()+interval '24 hours'
         WHERE id=$1 AND invitation_pending AND NOT is_active RETURNING email,language",
    )
    .bind(id)
    .bind(digest(&token))
    .fetch_optional(&mut *db)
    .await?;
    if let Some((email, language)) = account {
        return Ok(Invitation { email, language, token });
    }
    // Preserve the distinction between an unknown account and a link that
    // has already been accepted. Only failed renewals need this lookup.
    if super::lock_for_update(db, &[id]).await?.is_empty() {
        return Err(accounts::missing());
    }
    Err(ApiError::new(
        StatusCode::CONFLICT,
        "The account is not awaiting invitation acceptance",
    ))
}

#[derive(Deserialize)]
struct Acceptance {
    token: String,
    password: String,
    password_confirmation: String,
}

async fn accept(
    State(state): State<AppState>,
    Extension(project): Extension<AccountHooks>,
    observer: Option<Extension<super::UserAccessObserver>>,
    Extension(limit): Extension<LoginLimit>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Result<Json<Acceptance>, JsonRejection>,
) -> Result<Response, ApiError> {
    sessions::assert_same_origin(&headers)?;
    if let Some(response) = limit.check(&headers, peer, "invitation_rate_limit")? {
        return Ok(response);
    }
    let body = accounts::input(body)?;
    if body.token.len() != 43
        || !body
            .token
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == b'-' || ch == b'_')
        || body.password != body.password_confirmation
    {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid invitation token or password confirmation",
        ));
    }
    password::validate(&body.password)?;
    let id = body.redeem(&state, project, &headers).await?;
    super::notify_access_changed(
        observer.map(|Extension(value)| value),
        &state.pool,
        Some(id),
    )
    .await;
    Ok(StatusCode::NO_CONTENT.into_response())
}

impl Acceptance {
    /// Reject bad links before password hashing. Activation still rechecks the
    /// token and expiry atomically after acquiring the sharing lock.
    async fn redeem(
        self,
        state: &AppState,
        project: AccountHooks,
        headers: &HeaderMap,
    ) -> Result<i32, ApiError> {
        let digest = digest(&self.token);
        let invalid = || {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                localized(
                    headers,
                    [
                        "This invitation is invalid, expired or already used",
                        "Cette invitation est invalide, a expiré ou a déjà été utilisée",
                        "此邀请无效、已过期或已被使用",
                    ],
                ),
            )
        };
        let eligible = "invitation_digest=$1 AND invitation_pending AND NOT is_active AND invitation_expires_at>clock_timestamp()";
        let id: Option<i32> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT id FROM users WHERE {eligible}")))
            .bind(&digest)
            .fetch_optional(&state.pool)
            .await?;
        if id.is_none() {
            return Err(invalid());
        }
        let hash = password::hash(self.password).await?;
        let mut tx = state.pool.begin().await?;
        accounts::lock_sharing(&mut tx).await?;
        let id: i32 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!("UPDATE users SET hashed_password=$2,is_active=true,invitation_pending=false,invitation_digest=NULL,
             invitation_expires_at=NULL,failed_login_attempts=0,locked_until=NULL WHERE {eligible} RETURNING id")))
            .bind(digest).bind(hash).fetch_optional(&mut *tx).await?.ok_or_else(invalid)?;
        (project.project_access)(&mut tx, id, true).await?;
        crate::core::store::Invalidation::tables(&["users"]).commit(tx).await?;
        Ok(id)
    }
}
