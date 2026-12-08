//! Bind an LLM connection to a currently effective signed Chat declaration.
//! The Plugin registry alone decides whether a declaration is effective.

use axum::http::{HeaderMap, StatusCode, header};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, Postgres, Transaction};

use crate::app::plugin::provider::{self, ProviderPolicy};
pub(super) use crate::app::plugin::provider::{EndpointMatch, ProviderDeclaration};
use crate::core::{authorize, http::ApiError, user::Actor};

pub(in crate::app::llm) mod public;

pub(super) const PROVIDER_TYPE: &str = "openai_compatible";
pub(super) const CAPABILITIES: &[&str] = &["chat"];

pub(super) fn is_signed_code(code: &str) -> bool {
    // Signed contributions use the publisher namespace. Built-ins are not
    // namespaced, and an explicitly configured custom connection has no code.
    code.contains('.')
}

pub(super) async fn list(db: &mut PgConnection) -> Result<Vec<ProviderDeclaration>, sqlx::Error> {
    provider::list(db, policy()?).await
}

pub(super) async fn resolve(
    db: &mut PgConnection,
    code: &str,
) -> Result<Option<ProviderDeclaration>, sqlx::Error> {
    if !is_signed_code(code) {
        return Ok(None);
    }
    provider::resolve(db, policy()?, code).await
}

/// A legacy URL can supply readiness metadata, not transport authority.
pub(super) async fn match_readiness_endpoint(
    db: &mut PgConnection,
    base_url: &str,
) -> Result<EndpointMatch, sqlx::Error> {
    provider::match_endpoint(db, policy()?, base_url).await
}

pub(super) async fn fence(db: &mut PgConnection, code: &str) -> Result<(), sqlx::Error> {
    if is_signed_code(code) {
        provider::fence(db).await?;
    }
    Ok(())
}

/// Refresh the authenticated principal and its grant after waiting for the
/// registry fence. Keep both pinned until the dependent write commits.
pub(super) async fn lock_writer(
    db: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    headers: &HeaderMap,
    privileges: &[&str],
) -> Result<(), ApiError> {
    provider::fence(db).await?;
    if actor.web_session {
        actor.lock_web_session(db, headers).await?;
    } else {
        let token = headers
            .get(header::AUTHORIZATION)
            .and_then(|header| header.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer "))
            .ok_or_else(|| ApiError::unauthenticated(headers))?;
        let live: Option<i32> = sqlx::query_scalar(
            "SELECT u.id FROM public.users u JOIN public.user_tokens t ON t.user_id=u.id
             WHERE u.id=$1 AND u.is_active AND NOT u.invitation_pending AND t.enabled AND t.token_hash=$2
             FOR SHARE OF u,t",
        ).bind(actor.user.id).bind(hex::encode(Sha256::digest(token.as_bytes())))
            .fetch_optional(&mut **db).await?;
        if live.is_none() {
            return Err(ApiError::unauthenticated(headers));
        }
    }
    if !authorize::lock_any(db, actor.user.id, actor.role_id, privileges).await? {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "The required privilege is no longer available",
        ));
    }
    Ok(())
}

pub(super) fn unavailable() -> ApiError {
    super::provider_admin::invalid("The signed provider configuration is no longer available")
}

fn policy() -> Result<&'static ProviderPolicy, sqlx::Error> {
    ProviderPolicy::from_env().map_err(|detail| sqlx::Error::Protocol(detail.into()))
}

pub(super) fn matches_connection(
    declaration: &ProviderDeclaration,
    provider_type: &str,
    base_url: &str,
) -> bool {
    // A replacement may be signed and active while the local connection is
    // still configured for the old endpoint. Never send its key to a new URL.
    provider_type == PROVIDER_TYPE
        && declaration.base_url.trim_end_matches('/') == base_url.trim_end_matches('/')
}

pub(super) fn catalogue_item(profile: &ProviderDeclaration, connection: Option<Value>) -> Value {
    json!({
        "key": format!("catalog:{}", profile.code), "code": profile.code,
        "display_name": profile.display_name, "provider_type": PROVIDER_TYPE,
        "auth_type": profile.auth_type, "default_base_url": profile.base_url,
        "token_url": null, "documentation_url": "", "icon": "smart_toy", "color": "solaire-blue",
        "api_key_required": profile.requires_api_key(), "supports_transcription": false,
        "capabilities": CAPABILITIES, "configuration_fields": [],
        "supports_model_management": false, "supports_quota": false,
        "supports_management_key": false, "management_key_url": null,
        "is_custom": false, "connection": connection, "default_max_concurrent_calls": 10,
    })
}
