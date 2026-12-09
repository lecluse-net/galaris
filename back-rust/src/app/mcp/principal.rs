//! Visible agent tokens are bearer capabilities, not user sessions.

use axum::http::{HeaderMap, StatusCode, header};
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};

use crate::core::http::{ApiError, AppState};

pub(super) struct Principal {
    pub(super) agent_id: i32,
    pub(super) internal_driver: bool,
}

/// Hold the identity locks through the tool's policy check and read. A listed
/// tool or an initialized transport never grants a later request authority.
pub(super) async fn authenticate(
    state: &AppState,
    headers: &HeaderMap,
    agent_code: &str,
) -> Result<(Principal, Transaction<'static, Postgres>), ApiError> {
    let token = bearer(headers).ok_or_else(|| ApiError::unauthenticated(headers))?;
    let token_hash = hex::encode(Sha256::digest(token.as_bytes()));
    let missing_agent = || ApiError::new(StatusCode::NOT_FOUND, "Agent not found");
    if agent_code.chars().count() > 50 {
        return Err(missing_agent());
    }

    let mut tx = state.pool.begin().await?;
    let (agent_id, driver) = sqlx::query_as::<_, (i32, String)>(
        "SELECT id, agent_driver FROM public.agents
         WHERE code = $1 AND deleted_at IS NULL FOR SHARE",
    )
    .bind(agent_code)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(missing_agent)?;
    let hidden = sqlx::query_scalar::<_, bool>(
        "SELECT hidden FROM public.agent_mcp_tokens
         WHERE agent_id = $1 AND token_hash = $2 AND enabled FOR SHARE",
    )
    .bind(agent_id)
    .bind(token_hash)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| ApiError::unauthenticated(headers))?;

    // Managed-runtime credentials cannot borrow the public token's authority.
    // No run-context grants are implemented by this stateless reader.
    if headers.contains_key("x-galaris-run-context") {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Invalid runtime run context",
        ));
    }
    if hidden {
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            "A managed runtime MCP token requires its server-issued run context",
        ));
    }
    Ok((
        Principal {
            agent_id,
            internal_driver: driver == "internal",
        },
        tx,
    ))
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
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
