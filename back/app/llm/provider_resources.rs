use axum::http::StatusCode;
use serde_json::{Map, Value, json};
use url::Url;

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

pub(crate) fn client() -> Result<reqwest::Client, ApiError> {
    use std::sync::OnceLock;
    static TRANSPORT: OnceLock<Result<reqwest::Client, reqwest::Error>> = OnceLock::new();
    TRANSPORT
        .get_or_init(|| {
            // The SQLx and HTTP transports use the same Rustls ring implementation.
            crate::core::tls::install_default();
            reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .retry(reqwest::retry::never())
                .build()
        })
        .as_ref()
        .cloned()
        .map_err(|_| upstream("Provider transport is unavailable"))
}

pub(crate) fn upstream(detail: &'static str) -> ApiError {
    ApiError::new(StatusCode::BAD_GATEWAY, detail)
}

// Only catalogue pages use this deadline. The shared client also carries
// inference, speech and model downloads, which have separate lifetimes.
pub(crate) async fn catalog_json(request: reqwest::RequestBuilder) -> Result<Value, ApiError> {
    request_json(crate::core::http::control_request(request, 30)).await
}

pub(crate) async fn request_json(request: reqwest::RequestBuilder) -> Result<Value, ApiError> {
    let response = request
        .send()
        .await
        .map_err(|_| upstream("The provider request failed"))?;
    if !response.status().is_success() {
        let status = match response.status().as_u16() {
            401 => StatusCode::UNAUTHORIZED,
            403 => StatusCode::FORBIDDEN,
            429 => StatusCode::TOO_MANY_REQUESTS,
            _ => StatusCode::BAD_GATEWAY,
        };
        return Err(ApiError::new(status, "The provider rejected the request"));
    }
    read_json(response).await
}

pub(crate) async fn read_json(mut response: reqwest::Response) -> Result<Value, ApiError> {
    let mut buffer = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| upstream("The provider response was interrupted"))?
    {
        buffer
            .try_reserve(chunk.len())
            .map_err(|_| ApiError::internal())?;
        buffer.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&buffer).map_err(|_| upstream("The provider returned invalid JSON"))
}

pub(crate) fn bearer(
    mut request: reqwest::RequestBuilder,
    credential: Option<&str>,
) -> reqwest::RequestBuilder {
    if let Some(key) = credential {
        request = request.bearer_auth(key);
    }
    request
}

fn has_flag(modalities: &Value, flag: &str) -> bool {
    modalities[flag].as_bool() == Some(true)
}

pub(crate) fn list_contains(data: &Value, key: &str) -> bool {
    data.as_array().is_some_and(|items| {
        items
            .iter()
            .any(|v| v.as_str().is_some_and(|v| v.eq_ignore_ascii_case(key)))
    })
}

const INPUTS: &[&str] = &["text", "image", "file", "video", "audio"];
const OUTPUTS: &[&str] = &["text", "image", "file", "audio"];

pub(crate) fn directional(input: &Value, output: &Value, attachment: bool) -> Value {
    let mut result = Map::new();
    for (direction, modalities, names) in [("input", input, INPUTS), ("output", output, OUTPUTS)] {
        for &name in names {
            let yes = list_contains(modalities, name)
                || (name == "file" && list_contains(modalities, "pdf"))
                || (direction == "input"
                    && name == "image"
                    && attachment
                    && !["image", "file", "pdf"]
                        .iter()
                        .any(|name| list_contains(modalities, name)));
            result.insert(format!("{direction}_{name}"), Value::Bool(yes));
        }
    }
    Value::Object(result)
}

pub(crate) fn number(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_str().and_then(|value| value.parse::<f64>().ok()))
        .filter(|value| value.is_finite())
}

fn catalog_pricing(value: &Value) -> Value {
    let mut values = Map::new();
    for (raw, normalized, units) in [
        ("prompt", "input", 1_000_000.0),
        ("completion", "output", 1_000_000.0),
        ("input_cache_read", "cached_input", 1_000_000.0),
        ("input_cache_write", "cache_write", 1_000_000.0),
        ("request", "request", 1.0),
        ("image", "image", 1.0),
        ("audio", "audio", 1.0),
        ("web_search", "web_search", 1.0),
    ] {
        if let Some(price) =
            number(&value[raw]).filter(|price| *price >= 0.0 && (*price * units).is_finite())
        {
            values.insert(normalized.to_owned(), json!(price * units));
        }
    }
    if values.is_empty() {
        Value::Null
    } else {
        Value::Object(values)
    }
}

pub(crate) fn resource(id: &str, name: &str, kind: &str, source: &str) -> Value {
    json!({
        "id": id, "name": name, "resource_type": kind, "metadata_source": source,
        "description": null, "context_length": null, "pricing": null, "modalities": null,
        "known_modalities": [], "capabilities": null, "release_date": null,
        "status": null, "service_capabilities": [],
    })
}

pub(crate) fn add_capability(model: &mut Value, capability: &str) {
    let capabilities = model["service_capabilities"]
        .as_array_mut()
        .expect("normalized resource");
    if !capabilities.iter().any(|v| v == capability) {
        capabilities.push(json!(capability));
    }
}

pub(crate) fn model_from_wire(row: &Value, use_name: bool) -> Option<Value> {
    let id = row[if use_name { "name" } else { "id" }]
        .as_str()
        .filter(|id| !id.is_empty())?;
    let name = row["name"]
        .as_str()
        .or_else(|| row["display_name"].as_str())
        .unwrap_or(id);
    let mut model = resource(id, name, "model", "provider");
    model["description"] = row["description"]
        .as_str()
        .or_else(|| row["details"]["description"].as_str())
        .into();
    let context = [
        row["context_length"].as_i64(),
        row["top_provider"]["context_length"].as_i64(),
    ]
    .into_iter()
    .flatten()
    .filter(|n| *n > 0)
    .min();
    model["context_length"] = json!(context);
    model["pricing"] = catalog_pricing(&row["pricing"]);
    let inputs = &row["architecture"]["input_modalities"];
    let outputs = &row["architecture"]["output_modalities"];
    // A provider can include video-only models even in a filtered catalogue.
    if outputs.as_array().is_some_and(|values| {
        !values.is_empty()
            && values.iter().all(|value| {
                value
                    .as_str()
                    .is_some_and(|s| s.eq_ignore_ascii_case("video"))
            })
    }) {
        return None;
    }
    if [inputs, outputs]
        .into_iter()
        .any(|value| value.as_array().is_some_and(|items| !items.is_empty()))
    {
        model["modalities"] = directional(inputs, outputs, false);
        model["known_modalities"] =
            json!(model["modalities"].as_object()?.keys().collect::<Vec<_>>());
        for (marker, cap) in [
            ("decisions", "decision"),
            ("embeddings", "embedding"),
            ("image", "image_generation"),
            ("transcription", "transcription"),
            ("speech", "speech"),
            ("audio", "speech"),
            ("text", "chat"),
        ] {
            if list_contains(outputs, marker) {
                add_capability(&mut model, cap);
            }
        }
        if list_contains(inputs, "image") && list_contains(outputs, "text") {
            add_capability(&mut model, "vision");
        }
    }
    Some(model)
}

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

pub(crate) fn fill_capability(model: &mut Value, capability: &str) {
    let (input, output): (&[&str], &[&str]) = match capability {
        "vision" => (&["text", "image"], &["text"]),
        "embedding" | "decision" => (&["text"], &[]),
        "transcription" => (&["audio"], &["text"]),
        "speech" => (&["text"], &["audio"]),
        "audio_understanding" => (&["text", "audio"], &["text"]),
        "video_understanding" => (&["text", "video"], &["text"]),
        "sound_generation" | "music_generation" => (&["text"], &["audio"]),
        "image_generation" => (&["text"], &["image"]),
        "realtime_conversation" => (&["text", "audio"], &["text", "audio"]),
        _ => (&["text"], &["text"]),
    };
    // The HTTP response expands unknown fields to false. Only defaults
    // implied by the requested capability become known, and an explicit
    // refusal reported by the provider always wins.
    let defaults = directional(&json!(input), &json!(output), false);
    if model["modalities"].is_null() {
        model["modalities"] = defaults.clone();
    }
    for (field, enabled) in defaults.as_object().into_iter().flatten() {
        if enabled.as_bool() == Some(true) && !list_contains(&model["known_modalities"], field) {
            model["modalities"][field] = json!(true);
            if let Some(known) = model["known_modalities"].as_array_mut() {
                known.push(json!(field));
            }
        }
    }
    add_capability(model, capability);
}

pub(crate) fn append(base: &str, path: &str) -> String {
    format!("{}/{}", base.trim_end_matches('/'), path)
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

pub(crate) fn safe_endpoint(value: &str) -> Result<Url, ApiError> {
    let clean = provider_admin::clean_url(value)?;
    Url::parse(&clean).map_err(|_| provider_admin::invalid("Invalid provider URL"))
}

#[cfg(test)]
#[path = "tests/provider_resources/mod.rs"]
mod tests;
