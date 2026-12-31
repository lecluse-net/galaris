//! Bind an LLM connection to a currently effective signed Chat declaration.
//! The Plugin registry alone decides whether a declaration is effective.

use crate::core::authorize::ActorGrants as _;
use axum::http::HeaderMap;
use serde_json::{Value, json};
use sqlx::{PgConnection, Postgres, Transaction};

use crate::app::plugin::provider::{self, ProviderPolicy};
pub(crate) use crate::app::plugin::provider::{EndpointMatch, ProviderDeclaration};
use crate::core::{http::ApiError, user::Actor};

pub(in crate::app::llm) mod public;

pub(crate) const PROVIDER_TYPE: &str = "openai_compatible";
pub(crate) const CAPABILITIES: &[&str] = &["chat"];

pub(crate) fn is_signed_code(code: &str) -> bool {
    // Signed contributions use the publisher namespace. Built-ins are not
    // namespaced, and an explicitly configured custom connection has no code.
    code.contains('.')
}

pub(crate) async fn list(db: &mut PgConnection) -> Result<Vec<ProviderDeclaration>, sqlx::Error> {
    provider::list(db, policy()?).await
}

pub(crate) async fn resolve(
    db: &mut PgConnection,
    code: &str,
) -> Result<Option<ProviderDeclaration>, sqlx::Error> {
    if !is_signed_code(code) {
        return Ok(None);
    }
    provider::resolve(db, policy()?, code).await
}

/// A legacy URL can supply readiness metadata, not transport authority.
pub(crate) async fn match_readiness_endpoint(
    db: &mut PgConnection,
    base_url: &str,
) -> Result<EndpointMatch, sqlx::Error> {
    provider::match_endpoint(db, policy()?, base_url).await
}

pub(crate) async fn fence(db: &mut PgConnection, code: &str) -> Result<(), sqlx::Error> {
    if is_signed_code(code) {
        provider::fence(db).await?;
    }
    Ok(())
}

/// Refresh the authenticated principal and its grant after waiting for the
/// registry fence. Keep both pinned until the dependent write commits.
pub(crate) async fn lock_writer(
    db: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    headers: &HeaderMap,
    privileges: &[&str],
) -> Result<(), ApiError> {
    provider::fence(db).await?;
    actor.lock_grant(db, headers, privileges).await
}

pub(crate) fn unavailable() -> ApiError {
    super::provider_admin::invalid("The signed provider configuration is no longer available")
}

fn policy() -> Result<&'static ProviderPolicy, sqlx::Error> {
    ProviderPolicy::from_env().map_err(|detail| sqlx::Error::Protocol(detail.into()))
}

pub(crate) fn matches_connection(
    declaration: &ProviderDeclaration,
    provider_type: &str,
    base_url: &str,
) -> bool {
    // A replacement may be signed and active while the local connection is
    // still configured for the old endpoint. Never send its key to a new URL.
    provider_type == PROVIDER_TYPE
        && declaration.base_url.trim_end_matches('/') == base_url.trim_end_matches('/')
}

pub(crate) fn catalogue_item(profile: &ProviderDeclaration, connection: Option<Value>) -> Value {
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
