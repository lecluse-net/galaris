use axum::http::StatusCode;
use serde_json::Value;
#[cfg(test)]
use serde_json::json;

use super::{
    provider_admin::{self, Provider},
    provider_catalog::{self, ProviderProfile},
    provider_signed,
};
use crate::{
    bridge,
    core::http::{ApiError, AppState},
};

pub(super) static CATALOG: bridge::models_dev::Catalog<'static> =
    bridge::models_dev::Catalog::public(bridge::models_dev::Resources {
        fetch: |url| Box::pin(async move {
            let request = crate::core::http::control_request(client()?.get(url), 20);
            request_json(request).await
        }),
        resource,
        directional,
    });

pub(super) fn validate_capability(capability: &str) -> Result<(), ApiError> {
    if matches!(
        capability,
        "decision"
            | "chat"
            | "vision"
            | "image_generation"
            | "embedding"
            | "transcription"
            | "speech"
            | "realtime_conversation"
            | "audio_understanding"
            | "video_understanding"
            | "sound_generation"
            | "music_generation"
    ) {
        return Ok(());
    }
    Err(provider_admin::invalid("Unknown provider capability"))
}

pub(crate) use super::catalog::resources::*;

fn capability_matches(model: &Value, capability: &str) -> bool {
    if list_contains(&model["service_capabilities"], capability) {
        return true;
    }
    let id = model["id"].as_str().unwrap_or("").to_ascii_lowercase();
    if bridge::models_dev::llm::matches_capability(&id, capability) {
        return true;
    }
    let modalities = &model["modalities"];
    match capability {
        "chat" => {
            if modalities.is_null() {
                ![
                    "embedding",
                    "transcription",
                    "speech",
                    "image_generation",
                    "realtime_conversation",
                ]
                .iter()
                .any(|kind| capability_matches(model, kind))
            } else {
                has_flag(modalities, "output_text")
            }
        }
        "vision" => has_flag(modalities, "input_image"),
        "audio_understanding" => has_flag(modalities, "input_audio"),
        "video_understanding" => has_flag(modalities, "input_video"),
        _ => false,
    }
}

pub(crate) async fn standard_models(
    base: &str,
    key: Option<&str>,
    provider_type: &str,
    code: Option<&str>,
    capability: &str,
) -> Result<Vec<Value>, ApiError> {
    if provider_type == "decision" {
        return bridge::systemone::llm::decision_models(
            base,
            |url| Ok(bearer(client()?.get(url), key)),
            read_json,
            |row| model_from_wire(row, row["id"].is_null()),
        ).await;
    }
    if let Some(provider) = provider_catalog::managed(provider_type) {
        let url = safe_endpoint(&(provider.catalog_url)(base))?;
        let request = (provider.catalog_request)(client()?.get(url));
        let data = catalog_json(bearer(request, key)).await?;
        let rows = (provider.models)(data, capability)
            .ok_or_else(|| upstream("The provider returned an invalid model catalog"))?;
        return Ok(rows
            .iter()
            .filter_map(|row| model_from_wire(row, false))
            .filter(|model| capability == "decision" || capability_matches(model, capability))
            .collect());
    }
    let catalog = super::provider_catalog::management(code).catalog;
    let (path, query, guaranteed) = catalog.query(capability);
    let mut url = safe_endpoint(&append(base, path))?;
    if let Some((field, output)) = query {
        url.query_pairs_mut().append_pair(field, output);
    }
    let request = catalog.authenticate(client()?.get(url), key);
    let data = catalog_json(request).await?;
    let rows = data
        .as_array()
        .or_else(|| data["data"].as_array())
        .ok_or_else(|| upstream("The provider returned an invalid model catalog"))?;
    Ok(rows
        .iter()
        .filter_map(|row| model_from_wire(row, false))
        .filter(|model| {
            catalog
                .accepts(model, capability)
                .unwrap_or_else(|| guaranteed || capability_matches(model, capability))
        })
        .collect())
}

pub(super) async fn metadata(
    provider: &Provider<impl provider_admin::Credential>,
    model: &str,
) -> Result<Value, ApiError> {
    let Some(profile) = provider.legacy_profile() else {
        return Ok(Value::Null);
    };
    let Some(id) = profile.models_dev_id else {
        return Ok(Value::Null);
    };
    Ok(CATALOG.model(id, model, false)
        .await
        .unwrap_or_default())
}

pub(super) async fn defaults(state: &AppState, provider: &Provider, model: &str) -> Value {
    let profile = provider.legacy_profile().map(|profile| profile.code);
    let catalog_id = catalog_lookup(profile)(model);
    let mut public = metadata(provider, catalog_id).await.unwrap_or_default();
    let adapter = super::provider_catalog::management(profile);
    if catalog_id != model && public.is_object() {
        (adapter.alias)(&mut public, model, catalog_id);
    }
    let key = if adapter.metadata_key {
        let Ok(key) = provider_admin::credential(state, provider.api_key.as_deref()) else {
            return public;
        };
        key
    } else {
        None
    };
    adapter
        .catalog
        .metadata(&provider.base_url, key.as_deref(), model)
        .await
        .ok()
        .flatten()
        .unwrap_or(public)
}

pub(super) async fn discover(
    state: &AppState,
    provider: &Provider,
    capability: &str,
    refresh: bool,
) -> Result<Vec<Value>, ApiError> {
    let mut models = discover_resources(state, provider, capability, refresh).await?;
    if let Some(profile) = provider.legacy_profile() {
        enrich_provider_models(&CATALOG, profile, &mut models, refresh).await;
    }
    for model in &mut models {
        fill_capability(model, capability);
    }
    Ok(models)
}

fn catalog_lookup(profile: Option<&str>) -> fn(&str) -> &str {
    super::provider_catalog::management(profile).lookup
}

async fn enrich_provider_models(
    catalog: &bridge::models_dev::Catalog<'_>,
    profile: &ProviderProfile,
    models: &mut [Value],
    refresh: bool,
) {
    if let Some(id) = profile.models_dev_id {
        catalog
            .enrich(id, models, refresh, catalog_lookup(Some(profile.code)))
            .await;
    }
}

pub(super) async fn discover_live(
    state: &AppState,
    provider: &Provider,
    capability: &str,
) -> Result<Vec<Value>, ApiError> {
    discover_resources(state, provider, capability, false).await
}

async fn discover_resources(
    state: &AppState,
    provider: &Provider,
    capability: &str,
    refresh: bool,
) -> Result<Vec<Value>, ApiError> {
    if !provider.capabilities().contains(&capability) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!(
                "{} ne prend pas en charge la capacité {capability}",
                provider.name
            ),
        ));
    }
    if let Some(code) = provider.signed_code() {
        let declaration = provider_signed::resolve(&mut *state.pool.acquire().await?, code)
            .await?
            .filter(|profile| {
                provider_signed::matches_connection(
                    profile,
                    &provider.provider_type,
                    &provider.base_url,
                )
            })
            .ok_or_else(provider_signed::unavailable)?;
        let key = provider_admin::credential(state, provider.api_key.as_deref())?;
        if declaration.requires_api_key() && key.as_deref().is_none_or(|key| key.trim().is_empty())
        {
            return Err(provider_admin::invalid(
                "The provider credential is missing",
            ));
        }
        return standard_models(
            &declaration.base_url,
            key.as_deref(),
            provider_signed::PROVIDER_TYPE,
            None,
            capability,
        )
        .await;
    }
    let key = provider_admin::credential(state, provider.api_key.as_deref())?;
    let code = provider.legacy_profile().map(|p| p.code);
    let base = if capability == "transcription" && provider.profile().is_none() {
        provider
            .transcription_base_url
            .as_deref()
            .unwrap_or(&provider.base_url)
    } else {
        &provider.base_url
    };
    let adapter = super::provider_catalog::management(code);
    if let Some(account) = &adapter.account {
        return (account.models)(state, provider.id, provider.user_id).await;
    }
    let base = (super::provider_catalog::management(provider.catalog_code.as_deref()).catalog_base)(base);
    let request = super::provider_specialized::CatalogRequest {
        base: &base,
        key: key.as_deref(),
        configuration: &provider.configuration,
        capability,
        refresh,
        probe: false,
    };
    let mut models = match adapter.catalog.discover(request).await? {
        Some(rows) => rows,
        None => {
            standard_models(
                &base,
                key.as_deref(),
                &provider.provider_type,
                code,
                capability,
            )
            .await?
        }
    };
    adapter.catalog.supplement(&mut models, capability);
    Ok(models)
}

pub(super) async fn test(
    base: &str,
    key: Option<&str>,
    provider_type: &str,
    code: Option<&str>,
) -> Result<usize, ApiError> {
    standard_models(base, key, provider_type, code, "chat")
        .await
        .map(|models| models.len())
}

/// Only the explicit connection test sends a synthetic question. Listing
/// resources or saving a configuration must never trigger inference.
pub(super) async fn manage(
    state: &AppState,
    provider: &Provider,
    model: &str,
    pull: bool,
) -> Result<(), ApiError> {
    let adapter = provider
        .managed_provider()
        .filter(|_| provider.is_active)
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                "Model management is unavailable for this provider",
            )
        })?;
    if model.trim().is_empty() {
        return Err(provider_admin::invalid("A model name is required"));
    }
    let key = provider_admin::credential(state, provider.api_key.as_deref())?;
    let client = client()?;
    let request = (adapter.manage)(&client, &provider.base_url, model, pull);
    let response = bearer(request, key.as_deref())
        .send()
        .await
        .map_err(|_| upstream(adapter.management_failure))?;
    if !response.status().is_success() {
        return Err(upstream(adapter.management_rejection));
    }
    Ok(())
}


#[cfg(test)]
#[path = "tests/provider_resources/mod.rs"]
mod tests;
