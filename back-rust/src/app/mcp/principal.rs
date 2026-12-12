//! Visible agent tokens are bearer capabilities, not user sessions.

use axum::http::{HeaderMap, StatusCode, header};
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};

use crate::core::http::{ApiError, AppState, localized};

pub(super) struct Principal {
    pub(super) agent_id: i32,
    pub(super) token_id: i32,
    pub(super) internal_driver: bool,
    pub(super) managed: bool,
    pub(super) task: Option<(uuid::Uuid, i32)>,
    pub(super) french: bool,
}

/// Hold the identity locks through the tool's policy check and read. A listed
/// tool or an initialized transport never grants a later request authority.
pub(super) async fn authenticate(
    state: &AppState,
    headers: &HeaderMap,
    agent_code: &str,
    reserve: bool,
) -> Result<(Principal, Transaction<'static, Postgres>), ApiError> {
    let invalid = || {
        ApiError::new(
            StatusCode::UNAUTHORIZED,
            localized(
                headers,
                [
                    "Invalid MCP token",
                    "Jeton MCP invalide",
                    "Invalid MCP token",
                ],
            ),
        )
    };
    let token = bearer(headers).ok_or_else(|| {
        if headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .is_none_or(|v| v.trim().is_empty() || v.trim().eq_ignore_ascii_case("Bearer"))
        {
            ApiError::new(
                StatusCode::UNAUTHORIZED,
                localized(
                    headers,
                    [
                        "MCP token required",
                        "Jeton MCP requis",
                        "MCP token required",
                    ],
                ),
            )
        } else {
            invalid()
        }
    })?;
    let token_hash = hex::encode(Sha256::digest(token.as_bytes()));
    let missing_agent = || {
        ApiError::new(
            StatusCode::NOT_FOUND,
            localized(
                headers,
                ["Agent not found", "Agent introuvable", "Agent not found"],
            ),
        )
    };
    if agent_code.chars().count() > 50 {
        return Err(missing_agent());
    }

    let mut tx = state.pool.begin().await?;
    let (agent_id, driver) = sqlx::query_as::<_, (i32, String)>(
        if reserve {
            "SELECT id,agent_driver FROM public.agents WHERE code=$1 AND deleted_at IS NULL FOR NO KEY UPDATE"
        } else {
            "SELECT id, agent_driver FROM public.agents WHERE code = $1 AND deleted_at IS NULL FOR SHARE"
        },
    )
    .bind(agent_code)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(missing_agent)?;
    let (token_id, hidden) = sqlx::query_as::<_, (i32, bool)>(
        "SELECT id,hidden FROM public.agent_mcp_tokens
         WHERE agent_id = $1 AND token_hash = $2 AND enabled FOR SHARE",
    )
    .bind(agent_id)
    .bind(token_hash)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(invalid)?;

    // Each managed request must present the exact active principal and
    // its grant. Public tokens cannot acquire a runtime's delegated scope.
    let denied = || ApiError::new(StatusCode::FORBIDDEN, "Invalid runtime run context");
    let mut contexts = headers.get_all("x-galaris-run-context").iter();
    let task = if let Some(header) = contexts.next() {
        if contexts.next().is_some() || !hidden {
            return Err(denied());
        }
        let credential = header.to_str().map_err(|_| denied())?;
        let key = state.encryption.as_deref().ok_or_else(denied)?;
        crate::app::services::runtime_grants::mcp_context(
            &mut tx, key, credential, agent_id, token_id,
        )
        .await?
        .ok_or_else(denied)?
        .task
    } else if hidden {
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            "An external runtime MCP token requires its server-issued run context",
        ));
    } else {
        None
    };
    Ok((
        Principal {
            task,
            agent_id,
            token_id,
            internal_driver: driver == "internal" && !hidden,
            managed: hidden,
            french: crate::core::http::localized(headers, ["en", "fr", "en"]) == "fr",
        },
        tx,
    ))
}

pub(super) fn bearer(headers: &HeaderMap) -> Option<&str> {
    let mut values = headers.get_all(header::AUTHORIZATION).iter();
    let value = values.next()?.to_str().ok()?;
    if values.next().is_some() {
        return None;
    }
    let mut parts = value.split_ascii_whitespace();
    let scheme = parts.next()?;
    let token = parts.next()?;
    (scheme.eq_ignore_ascii_case("bearer") && token.len() <= 512 && parts.next().is_none())
        .then_some(token)
}

/// Resolve a managed token only for the run accounting endpoint. Keep this
/// separate from public MCP tool authentication and its run-context rules.
pub(crate) async fn accounting_agent(
    db: &mut sqlx::PgConnection,
    headers: &HeaderMap,
) -> Result<Option<i32>, sqlx::Error> {
    Ok(super::system::runtime_principal(db, headers)
        .await?
        .map(|(agent, _)| agent))
}
