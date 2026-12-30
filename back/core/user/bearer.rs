//! REST and sockets use the same bearer rules. Only a single HTTP operation
//! or a bounded delivery batch shares a signing key. Never attach it to Actor.
use axum::http::{HeaderMap, header};
use chrono::Utc;
use jsonwebtoken::{Algorithm, DecodingKey, Validation, decode};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use sqlx::{FromRow, PgPool};

use super::{Actor, PROFILE_COLUMNS, Profile, sessions};
use crate::core::http::{ApiError, AppState};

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

#[derive(FromRow)]
struct Principal {
    #[sqlx(flatten)]
    user: Profile,
    #[sqlx(default)]
    slot: i64,
    #[sqlx(default)]
    api_token_label: Option<String>,
}

impl Actor {
    pub(super) async fn from_headers(
        state: &AppState,
        headers: &HeaderMap,
    ) -> Result<(Self, Option<String>), ApiError> {
        let token = headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer "))
            .filter(|value| !value.is_empty())
            .ok_or_else(|| ApiError::unauthenticated(headers))?;
        Self::authenticate_one(state, headers, token).await
    }

    pub(crate) async fn authenticate(
        state: &AppState,
        headers: &HeaderMap,
        token: &str,
    ) -> Result<Self, ApiError> {
        Self::authenticate_one(state, headers, token)
            .await
            .map(|(actor, _)| actor)
    }

    async fn authenticate_one(
        state: &AppState,
        headers: &HeaderMap,
        token: &str,
    ) -> Result<(Self, Option<String>), ApiError> {
        let verifier = Verifier::load(state, &[token]).await?;
        let denied = || ApiError::unauthenticated(headers);
        match credential(token, verifier.as_ref()).ok_or_else(denied)? {
            Credential::Browser(mut claims) => {
                let user = sessions::session_profile(
                    &state.pool,
                    claims.user_id,
                    claims.auth_version,
                    Some(&claims.sub),
                    claims.session_family.as_deref(),
                )
                .await?
                .ok_or_else(denied)?;
                Ok((claims.actor(user), verifier.map(|verified| verified.key)))
            }
            Credential::Token(hash) => {
                let row = sqlx::query_as::<_, Principal>(sqlx::AssertSqlSafe(format!(
                    "SELECT {PROFILE_COLUMNS},coalesce(t.label,'') AS api_token_label
                     FROM public.user_tokens t JOIN public.users ON users.id=t.user_id
                     WHERE t.token_hash=$1 AND t.enabled AND users.is_active AND NOT users.invitation_pending"
                )))
                .bind(&hash)
                .fetch_optional(&state.pool)
                .await?
                .ok_or_else(denied)?;
                Ok((row.api_actor(hash), None))
            }
        }
    }

    /// One slot per bearer, including rejected and duplicate credentials.
    /// Never group by user ID: families, roles and tokens can differ.
    pub(crate) async fn authenticate_many(
        state: &AppState,
        tokens: &[&str],
    ) -> Result<Vec<Option<Self>>, ApiError> {
        let mut actors = (0..tokens.len()).map(|_| None).collect::<Vec<_>>();
        let mut browser = Vec::new();
        let mut api = Vec::new();
        let verifier = Verifier::load(state, tokens).await?;
        for (slot, &token) in tokens.iter().enumerate() {
            match credential(token, verifier.as_ref()) {
                Some(Credential::Browser(claims)) => browser.push((slot, claims)),
                Some(Credential::Token(hash)) => api.push((slot, hash)),
                None => {}
            }
        }
        drop(verifier);
        if !browser.is_empty() {
            browser_profiles(&state.pool, &mut browser, &mut actors).await?;
        }
        if !api.is_empty() {
            token_profiles(&state.pool, &mut api, &mut actors).await?;
        }
        Ok(actors)
    }
}

struct Verifier {
    key: String,
    decoder: DecodingKey,
    validation: Validation,
}

impl Verifier {
    async fn load(state: &AppState, tokens: &[&str]) -> Result<Option<Self>, ApiError> {
        if tokens
            .iter()
            .all(|token| token.starts_with("ut_") || token.starts_with("mcp_"))
        {
            return Ok(None);
        }
        let key = sessions::signing_key(state).await?;
        let decoder = DecodingKey::from_secret(key.as_bytes()).map_err(|_| ApiError::internal())?;
        let mut validation = Validation::new(Algorithm::HS256);
        validation.leeway = 0;
        validation.validate_nbf = true;
        Ok(Some(Self {
            key,
            decoder,
            validation,
        }))
    }
}

enum Credential {
    Browser(Claims),
    Token(String),
}

fn credential(token: &str, verifier: Option<&Verifier>) -> Option<Credential> {
    if token.starts_with("mcp_") {
        return None;
    }
    if !token.starts_with("ut_") {
        let verifier = verifier?;
        if let Ok(ticket) = decode::<Claims>(token, &verifier.decoder, &verifier.validation) {
            let claims = ticket.claims;
            let now = Utc::now().timestamp();
            // Historical tickets can omit iat. exp is exclusive.
            return (claims.iat <= now && now < claims.exp).then_some(Credential::Browser(claims));
        }
    }
    // Historical API tokens are not necessarily prefixed with ut_.
    Some(Credential::Token(hex::encode(Sha256::digest(
        token.as_bytes(),
    ))))
}

impl Claims {
    fn actor(&mut self, user: Profile) -> Actor {
        Actor {
            user,
            role_id: self.role_id,
            web_session: true,
            session_family: self.session_family.take(),
            auth_version: self.auth_version,
            api_token_label: None,
            api_token_hash: None,
        }
    }
}

impl Principal {
    fn api_actor(self, hash: String) -> Actor {
        Actor {
            user: self.user,
            role_id: None,
            web_session: false,
            session_family: None,
            auth_version: 0,
            api_token_label: self.api_token_label,
            api_token_hash: Some(hash),
        }
    }
}

async fn browser_profiles(
    pool: &PgPool,
    browser: &mut [(usize, Claims)],
    actors: &mut [Option<Actor>],
) -> Result<(), sqlx::Error> {
    let rows = sqlx::query_as::<_, Principal>(sqlx::AssertSqlSafe(format!(
        "SELECT {PROFILE_COLUMNS},c.slot
         FROM unnest($1::int[], $2::int[], $3::text[], $4::text[])
             WITH ORDINALITY AS c(user_id,auth_version,email,family,slot)
         JOIN public.users ON users.id=c.user_id
         WHERE users.is_active AND NOT users.invitation_pending
           AND users.auth_version=c.auth_version AND users.email=c.email
           AND (c.family IS NULL OR EXISTS(
               SELECT FROM public.user_refresh_sessions s WHERE s.user_id=users.id
               AND s.family_id=c.family AND s.revoked_at IS NULL AND s.expires_at>clock_timestamp()))"
    )))
    .bind(browser.iter().map(|(_, c)| c.user_id).collect::<Vec<_>>())
    .bind(browser.iter().map(|(_, c)| c.auth_version).collect::<Vec<_>>())
    .bind(browser.iter().map(|(_, c)| c.sub.as_str()).collect::<Vec<_>>())
    .bind(browser.iter().map(|(_, c)| c.session_family.as_deref()).collect::<Vec<_>>())
    .fetch_all(pool)
    .await?;
    for row in rows {
        let (slot, claims) = &mut browser[row.slot as usize - 1];
        actors[*slot] = Some(claims.actor(row.user));
    }
    Ok(())
}

async fn token_profiles(
    pool: &PgPool,
    api: &mut [(usize, String)],
    actors: &mut [Option<Actor>],
) -> Result<(), sqlx::Error> {
    let rows = sqlx::query_as::<_, Principal>(sqlx::AssertSqlSafe(format!(
        "SELECT {PROFILE_COLUMNS},c.slot,coalesce(t.label,'') AS api_token_label
         FROM unnest($1::text[]) WITH ORDINALITY AS c(hash,slot)
         JOIN public.user_tokens t ON t.token_hash=c.hash AND t.enabled
         JOIN public.users ON users.id=t.user_id
         WHERE users.is_active AND NOT users.invitation_pending"
    )))
    .bind(
        api.iter()
            .map(|(_, hash)| hash.as_str())
            .collect::<Vec<_>>(),
    )
    .fetch_all(pool)
    .await?;
    for row in rows {
        let (slot, hash) = &mut api[row.slot as usize - 1];
        actors[*slot] = Some(row.api_actor(std::mem::take(hash)));
    }
    Ok(())
}
