use axum::http::StatusCode;
use serde_json::Value;
#[cfg(test)]
use serde_json::json;
use super::provider_admin::{self, Provider};
pub(crate) use super::catalog::specialized::*;
use crate::core::http::{ApiError, AppState};

pub(super) fn has_quota(code: &str) -> bool {
    let adapter = super::provider_catalog::management(Some(code));
    adapter.quota.is_some() || adapter.account.is_some()
}

pub(super) async fn quota(state: &AppState, p: &Provider) -> Result<Value, ApiError> {
    let profile = p
        .legacy_profile()
        .filter(|p| has_quota(p.code))
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                "This provider does not publish quota information",
            )
        })?;
    let adapter = profile.adapter;
    if let Some(account) = &adapter.account {
        return (account.quota)(state, p.id, p.user_id).await;
    }
    let key = provider_admin::credential(state, p.api_key.as_deref())?;
    let management = if adapter.management_key && p.catalog_code.as_deref() == Some(profile.code) {
        provider_admin::credential(state, p.management_api_key.as_deref())?
    } else {
        None
    };
    let quota = adapter.quota.expect("quota support checked");
    (quota)(&p.base_url, key.as_deref(), management.as_deref()).await
}

#[cfg(test)]
use super::provider_resources;
#[cfg(test)]
#[path = "tests/provider_specialized/mod.rs"]
mod tests;
