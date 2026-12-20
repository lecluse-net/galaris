use std::time::Duration;

use axum::http::StatusCode;
use serde_json::{Map, Value, json};
use url::Url;

use super::{
    provider_admin::{self, CODEX, Provider},
    provider_catalog::ProviderProfile,
    provider_signed,
};
use crate::{
    bridge,
    core::http::{ApiError, AppState},
};

const MAX_JSON: usize = 16_000_000;
pub(super) const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(30);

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
            | "video_generation"
    ) {
        return Ok(());
    }
    Err(provider_admin::invalid("Unknown provider capability"))
}

pub(crate) fn client() -> Result<reqwest::Client, ApiError> {
    super::rig::provider_transport()
        .ok()
        .and_then(|client| client.inner().cloned())
        .ok_or_else(|| upstream("Provider transport is unavailable"))
}

pub(crate) fn upstream(detail: &'static str) -> ApiError {
    ApiError::new(StatusCode::BAD_GATEWAY, detail)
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
    if response
        .content_length()
        .is_some_and(|len| len > MAX_JSON as u64)
    {
        return Err(upstream("The provider response is too large"));
    }
    let mut buffer = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| upstream("The provider response was interrupted"))?
    {
        if chunk.len() > MAX_JSON - buffer.len() {
            return Err(upstream("The provider response is too large"));
        }
        buffer.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&buffer).map_err(|_| upstream("The provider returned invalid JSON"))
}

fn bearer(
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

fn list_contains(data: &Value, key: &str) -> bool {
    data.as_array().is_some_and(|items| {
        items
            .iter()
            .any(|v| v.as_str().is_some_and(|v| v.eq_ignore_ascii_case(key)))
    })
}

const MODALITIES: &[&str] = &["text", "image", "file", "video", "audio"];

pub(crate) fn directional(input: &Value, output: &Value, attachment: bool) -> Value {
    let mut result = Map::new();
    for (direction, modalities) in [("input", input), ("output", output)] {
        for &name in MODALITIES {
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

fn model_from_wire(row: &Value, use_name: bool) -> Option<Value> {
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
    let hints: &[&str] = match capability {
        "embedding" => &["embedding", "embed-", "/embed", "bge-", "e5-"],
        "transcription" => &[
            "whisper",
            "transcrib",
            "speech-to-text",
            "scribe",
            "asr",
            "/stt",
            "-stt",
            "stt-",
        ],
        "speech" => &["text-to-speech", "/tts", "-tts", "tts-", "speech", "voice"],
        "realtime_conversation" => &["gpt-realtime", "realtime-preview"],
        "image_generation" => &[
            "dall-e",
            "gpt-image",
            "imagen",
            "nano-banana",
            "flash-image",
            "flux",
            "stable-diffusion",
            "seedream",
        ],
        _ => &[],
    };
    if hints.iter().any(|hint| id.contains(hint)) {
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
        "video_generation" => (&["text"], &["video"]),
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

fn openrouter_catalog(capability: &str) -> (&str, Option<&str>, bool) {
    match capability {
        "embedding" => ("embeddings/models", None, true),
        "image_generation" => ("images/models", None, true),
        "video_generation" => ("videos/models", None, true),
        "vision" | "audio_understanding" | "video_understanding" => ("models", Some("text"), false),
        "decision" => ("models", Some("decisions"), false),
        "music_generation" => ("models", Some("audio"), false),
        "speech" => ("models", Some("speech"), true),
        "transcription" => ("models", Some("transcription"), true),
        _ => ("models", Some("text"), true),
    }
}

fn append(base: &str, path: &str) -> String {
    format!("{}/{}", base.trim_end_matches('/'), path)
}

async fn standard_models(
    base: &str,
    key: Option<&str>,
    provider_type: &str,
    code: Option<&str>,
    capability: &str,
) -> Result<Vec<Value>, ApiError> {
    if provider_type == "decision" {
        return decision_models(base, key).await;
    }
    let ollama = provider_type == "ollama";
    let (path, query, guaranteed) = if ollama {
        ("api/tags", None, false)
    } else if code == Some("openrouter") {
        openrouter_catalog(capability)
    } else {
        ("models", None, false)
    };
    let mut url = safe_endpoint(&append(base, path))?;
    if let Some(output) = query {
        url.query_pairs_mut()
            .append_pair("output_modalities", output);
    }
    let mut request = client()?.get(url).timeout(DISCOVERY_TIMEOUT);
    if ollama {
        request = request.header("content-type", "application/json");
    }
    request = if code == Some("anthropic-api") {
        if let Some(key) = key {
            request
                .header("x-api-key", key)
                .header("anthropic-version", "2023-06-01")
        } else {
            request
        }
    } else {
        bearer(request, key)
    };
    let data = request_json(request).await?;
    let rows = if ollama {
        data["models"].as_array()
    } else {
        data.as_array().or_else(|| data["data"].as_array())
    }
    .ok_or_else(|| upstream("The provider returned an invalid model catalog"))?;
    Ok(rows
        .iter()
        .filter(|row| {
            if !ollama {
                return true;
            }
            let caps = &row["capabilities"];
            if capability == "decision" {
                list_contains(caps, "decision")
            } else {
                !list_contains(caps, "decision") || list_contains(caps, "completion")
            }
        })
        .filter_map(|row| model_from_wire(row, ollama))
        .filter(|model| {
            if code == Some("openrouter") && capability == "music_generation" {
                return matches!(
                    model["id"].as_str(),
                    Some("google/lyria-3-pro-preview" | "google/lyria-3-clip-preview")
                );
            }
            (ollama && capability == "decision")
                || guaranteed
                || capability_matches(model, capability)
        })
        .collect())
}

async fn decision_models(base: &str, key: Option<&str>) -> Result<Vec<Value>, ApiError> {
    use bridge::systemone::{Protocol, decision_endpoint};

    let url = decision_endpoint(Protocol::SystemOne, base)
        .ok()
        .and_then(|endpoint| endpoint.join("models").ok())
        .ok_or_else(|| provider_admin::invalid("Invalid decision provider URL"))?;
    let response = bearer(client()?.get(url).timeout(DISCOVERY_TIMEOUT), key)
        .send()
        .await
        .map_err(|_| upstream("The provider request failed"))?;
    // A standalone decision server can expose inference without a model catalog.
    if matches!(response.status().as_u16(), 404 | 405 | 501) {
        return Ok(Vec::new());
    }
    if !response.status().is_success() {
        return Err(upstream("The provider rejected the model catalog request"));
    }
    let data = read_json(response).await?;
    let rows = data["models"]
        .as_array()
        .or_else(|| data["data"].as_array())
        .ok_or_else(|| upstream("The provider returned an invalid model catalog"))?;
    Ok(rows
        .iter()
        .filter_map(|row| {
            let outputs = &row["architecture"]["output_modalities"];
            if outputs.as_array().is_some_and(|values| !values.is_empty())
                && !list_contains(outputs, "decisions")
            {
                return None;
            }
            let mut model = model_from_wire(row, row["id"].is_null())?;
            model["service_capabilities"] = json!(["decision"]);
            Some(model)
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
    Ok(bridge::models_dev::model(id, model, false)
        .await
        .unwrap_or_default())
}

pub(super) async fn defaults(state: &AppState, provider: &Provider, model: &str) -> Value {
    let profile = provider.legacy_profile().map(|profile| profile.code);
    let catalog_id = catalog_lookup(profile)(model);
    let mut public = metadata(provider, catalog_id).await.unwrap_or_default();
    if catalog_id != model && public.is_object() {
        public["id"] = json!(model);
        public["name"] = json!(format!(
            "{} Fast",
            public["name"].as_str().unwrap_or(catalog_id)
        ));
    }
    let live = match profile {
        Some("openrouter") => openrouter_metadata(state, provider, model).await,
        Some("mammouth") => super::provider_specialized::mammouth(&provider.base_url, "")
            .await
            .map(|mut models| models.drain(..).find(|row| row["id"] == model)),
        _ => Ok(None),
    };
    live.ok().flatten().unwrap_or(public)
}

async fn openrouter_metadata(
    state: &AppState,
    p: &Provider,
    id: &str,
) -> Result<Option<Value>, ApiError> {
    let mut url = safe_endpoint(&append(&p.base_url, "models"))?;
    url.query_pairs_mut()
        .append_pair("output_modalities", "all");
    let key = provider_admin::credential(state, p.api_key.as_deref())?;
    let data = request_json(bearer(
        client()?.get(url).timeout(DISCOVERY_TIMEOUT),
        key.as_deref(),
    ))
    .await?;
    Ok(data["data"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|row| row["id"] == id)
        .and_then(|row| model_from_wire(row, false)))
}

pub(super) async fn discover(
    state: &AppState,
    provider: &Provider,
    capability: &str,
    refresh: bool,
) -> Result<Vec<Value>, ApiError> {
    let mut models = discover_resources(state, provider, capability, refresh).await?;
    if let Some(profile) = provider.legacy_profile() {
        enrich_provider_models(&bridge::models_dev::CATALOG, profile, &mut models, refresh).await;
    }
    for model in &mut models {
        fill_capability(model, capability);
    }
    Ok(models)
}

fn catalog_lookup(profile: Option<&str>) -> fn(&str) -> &str {
    if profile == Some(CODEX) {
        |model| {
            model
                .strip_suffix(":fast")
                .filter(|base| !base.is_empty())
                .unwrap_or(model)
        }
    } else {
        |model| model
    }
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
    let normalized = (provider.catalog_code.as_deref() == Some("perplexity"))
        .then(|| bridge::perplexity::configured_base_url(base));
    let base = normalized.as_deref().unwrap_or(base);
    let mut models = match code {
        Some(CODEX) => {
            bridge::openai::codex::catalog::models(state, provider.id, provider.user_id).await?
        }
        Some("elevenlabs" | "google-cloud-tts" | "azure-speech" | "byteplus" | "sunoapi") => {
            super::provider_specialized::resources(provider, key.as_deref(), capability, refresh).await?
        }
        Some("huggingface") if !matches!(capability, "chat" | "vision") => {
            super::provider_specialized::huggingface(key.as_deref(), capability).await?
        }
        Some("mammouth") => {
            let rows =
                super::provider_specialized::mammouth(&provider.base_url, capability).await?;
            if !rows.is_empty() {
                super::provider_specialized::verify_mammouth(
                    &provider.base_url,
                    key.as_deref(),
                    &rows,
                )
                .await?;
            }
            rows
        }
        _ => {
            standard_models(
                base,
                key.as_deref(),
                &provider.provider_type,
                code,
                capability,
            )
            .await?
        }
    };
    if code == Some("openai-api") && capability == "speech" {
        for voice in [
            "alloy", "ash", "ballad", "coral", "echo", "sage", "shimmer", "verse", "marin", "cedar",
        ] {
            let mut label = voice.to_owned();
            label[..1].make_ascii_uppercase();
            models.push(resource(
                &format!("voice:{voice}"),
                &label,
                "voice",
                "provider-catalog",
            ));
        }
    }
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
pub(super) async fn test_decision(
    base: &str,
    key: Option<&str>,
    model: Option<&str>,
) -> Result<String, ApiError> {
    use crate::app::harness::decision::DecisionRequest;
    use bridge::systemone::{Protocol, decide};

    let questions = serde_json::from_value(json!({
        "color": {"type":"choice", "instructions":"Choose the stated color.",
                  "criteria":{"blue":"Blue","red":"Red"}}
    }))
    .map_err(|_| ApiError::internal())?;
    let transport = super::rig::provider_transport()
        .map_err(|_| upstream("Provider transport is unavailable"))?;
    let response = decide(
        Protocol::SystemOne,
        &transport,
        base,
        key.unwrap_or_default(),
        DecisionRequest {
            model: model.unwrap_or_default(),
            system_prompt: "Read the sample.",
            prompt: "The color is blue.",
            questions: &questions,
            timeout: Some(DISCOVERY_TIMEOUT),
        },
    )
    .await
    .map_err(|_| upstream("The provider did not return a valid decision"))?;
    Ok(response.model)
}

pub(super) async fn manage(
    state: &AppState,
    provider: &Provider,
    model: &str,
    pull: bool,
) -> Result<(), ApiError> {
    if !provider.is_active || !provider.manages_models() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Model management is unavailable for this provider",
        ));
    }
    if model.trim().is_empty() {
        return Err(provider_admin::invalid("A model name is required"));
    }
    let key = provider_admin::credential(state, provider.api_key.as_deref())?;
    let client = client()?;
    let request = if pull {
        client
            .post(append(&provider.base_url, "api/pull"))
            .json(&json!({"name":model,"stream":false}))
            .timeout(Duration::from_secs(600))
    } else {
        client
            .delete(append(&provider.base_url, "api/delete"))
            .json(&json!({"name":model}))
            .timeout(DISCOVERY_TIMEOUT)
    };
    let response = bearer(request, key.as_deref())
        .send()
        .await
        .map_err(|_| upstream("Ollama model management failed"))?;
    if !response.status().is_success() {
        return Err(upstream("Ollama rejected the model operation"));
    }
    Ok(())
}

pub(crate) fn safe_endpoint(value: &str) -> Result<Url, ApiError> {
    let clean = provider_admin::clean_url(value)?;
    Url::parse(&clean).map_err(|_| provider_admin::invalid("Invalid provider URL"))
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn decision_discovery_and_explicit_probe_use_the_configured_protocol() {
        use axum::{
            Json, Router,
            http::HeaderMap,
            routing::{get, post},
        };
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let (tx, mut calls) = tokio::sync::mpsc::unbounded_channel();
        let server = Router::new()
            .route("/service/v1/models", get(|headers: HeaderMap| async move {
                assert_eq!(headers["authorization"], "Bearer test-key");
                Json(json!({"models":[{"name":"choice-latest","description":"Synthetic classifier"}]}))
            }))
            .route("/api/tags", get(|| async {
                Json(json!({"models":[{"name":"choice:v1","capabilities":["decision"]},
                                      {"name":"synthetic-chat","capabilities":["completion"]},
                                      {"name":"legacy"}]}))
            }))
            .route("/{*path}", post(move |headers: HeaderMap, Json(body): Json<Value>| async move {
                tx.send((headers, body.clone())).unwrap();
                let choice = if body["model"] == "broken" { "unknown" } else { "blue" };
                Json(json!({"model":"fixture","answers":{"color":{"choice":choice}}}))
            }));
        let task = tokio::spawn(async move { axum::serve(listener, server).await.unwrap() });
        let url = format!("{base}/service/v1/systemone");
        let models = decision_models(&url, Some("test-key")).await.unwrap();
        assert_eq!(models.len(), 1);
        assert_eq!(models[0]["id"], "choice-latest");
        assert_eq!(models[0]["description"], "Synthetic classifier");
        assert!(decision_models(&base, None).await.unwrap().is_empty());
        let ollama = standard_models(&base, None, "ollama", None, "decision")
            .await
            .unwrap();
        assert_eq!(ollama.len(), 1);
        assert_eq!(ollama[0]["id"], "choice:v1");
        let chat = standard_models(&base, None, "ollama", None, "chat")
            .await
            .unwrap();
        assert_eq!(chat.len(), 2);
        assert!(chat.iter().all(|m| m["id"] != "choice:v1"));
        assert!(calls.try_recv().is_err());
        assert_eq!(
            test_decision(&url, Some("test-key"), Some("choice-latest"))
                .await
                .unwrap(),
            "fixture"
        );
        let (headers, body) = calls.try_recv().unwrap();
        assert_eq!(headers["authorization"], "Bearer test-key");
        assert_eq!(body["model"], "choice-latest");
        assert_eq!(
            body["questions"]["color"]["criteria"]
                .as_object()
                .unwrap()
                .len(),
            2
        );
        assert_eq!(test_decision(&base, None, None).await.unwrap(), "fixture");
        let (headers, body) = calls.try_recv().unwrap();
        assert!(!headers.contains_key("authorization"));
        assert!(body.get("model").is_none());
        assert!(test_decision(&url, None, Some("broken")).await.is_err());
        task.abort();
    }

    #[tokio::test]
    async fn byteplus_catalogue_advertises_only_supported_video_models() {
        let profile = super::super::provider_catalog::by_code("byteplus").unwrap();
        assert_eq!(profile.auth_type, "api_key");
        assert_eq!(profile.provider_type, "byteplus");
        assert_eq!(
            profile.base_url,
            "https://operator.las.ap-southeast-1.bytepluses.com/api/v1"
        );
        let provider = Provider {
            id: 1,
            name: "Synthetic provider".into(),
            catalog_code: Some(profile.code.into()),
            provider_type: profile.provider_type.into(),
            base_url: profile.base_url.into(),
            transcription_base_url: None,
            api_key: None,
            management_api_key: None,
            oauth_credentials: None,
            user_id: None,
            subscription_acknowledged: false,
            chatgpt_configured: false,
            configuration: json!({}),
            is_active: true,
            max_concurrent_calls: None,
            created_at: chrono::Utc::now(),
            updated_at: None,
        };
        let state = AppState {
            pool: sqlx::PgPool::connect_lazy("postgres://localhost/rust_test").unwrap(),
            secure_cookies: false,
            encryption: None,
            shutdown: tokio_util::sync::CancellationToken::new(),
        };
        let models = discover(&state, &provider, "video_generation", false)
            .await
            .unwrap();
        assert_eq!(models.len(), 4);
        for (row, id) in models.iter().zip([
            "dreamina-seedance-2-0-260128",
            "dreamina-seedance-2-0-fast-260128",
            "dreamina-seedance-2-0-mini-260615",
            "dreamina-seedance-2-5-260628",
        ]) {
            assert_eq!(row["id"], id);
            assert_eq!(row["name"], id);
            assert_eq!(row["metadata_source"], "provider-catalog");
            assert_eq!(row["service_capabilities"], json!(["video_generation"]));
        }
        assert!(discover(&state, &provider, "chat", false).await.is_err());
    }

    use super::*;
    #[test]
    fn compatible_catalog_preserves_units_modalities_and_model_names() {
        let model = model_from_wire(&json!({
            "id":"owner/model / opaque",
            "pricing":{"prompt":"0.000002","completion":"0.000003","input_cache_read":"0"},
            "architecture":{"input_modalities":["text","image","pdf"],"output_modalities":["text"]},
            "context_length":2048, "top_provider":{"context_length":1024},
        }), false).unwrap();
        assert_eq!(model["id"], "owner/model / opaque");
        assert_eq!(
            model["pricing"],
            json!({"input":2.0,"output":3.0,"cached_input":0.0})
        );
        assert_eq!(model["context_length"], 1024);
        assert!(capability_matches(&model, "vision"));
        assert_eq!(model["modalities"]["input_file"], true);
        assert!(!capability_matches(&model, "embedding"));
    }

    #[tokio::test]
    async fn live_discovery_enriches_unknown_modalities_and_keeps_codex_variants() {
        use axum::{Json, Router, routing::get};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/api.json", listener.local_addr().unwrap());
        let router = Router::new().route("/api.json", get(|| async {
            Json(json!({"openai":{"models":{
                "catalog/model":{"cost":{"input":2},"modalities":{"input":["text","image","pdf"],"output":["text","audio"]}},
                "catalog/model:fast":{"cost":{"input":999}},
            }}}))
        }));
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let catalog = bridge::models_dev::Catalog::for_test(&url);

        let mut codex = [resource(
            "catalog/model:fast",
            "Model Fast",
            "model",
            "provider",
        )];
        codex[0]["modalities"] = directional(&json!(["text"]), &json!(["text"]), false);
        codex[0]["known_modalities"] = json!(["input_text", "input_image", "output_text"]);
        enrich_provider_models(&catalog, &bridge::openai::CODEX_PROFILE, &mut codex, false).await;
        assert_eq!(codex[0]["id"], "catalog/model:fast");
        assert_eq!(codex[0]["name"], "Model Fast");
        assert_eq!(codex[0]["pricing"]["input"], 2.0);
        assert_eq!(codex[0]["modalities"]["input_image"], false);
        assert_eq!(codex[0]["modalities"]["input_file"], true);
        assert_eq!(codex[0]["modalities"]["output_audio"], true);
        assert!(list_contains(&codex[0]["known_modalities"], "output_audio"));

        let generic = model_from_wire(
            &json!({"id":"catalog/model","architecture":{
                "input_modalities":[],"output_modalities":[],
            }}),
            false,
        )
        .unwrap();
        let mut ordinary = [
            generic.clone(),
            resource("catalog/model:fast", "Model", "model", "provider"),
        ];
        assert!(generic["modalities"].is_null());
        assert_eq!(generic["known_modalities"], json!([]));
        enrich_provider_models(&catalog, &bridge::openai::API_PROFILE, &mut ordinary, false).await;
        assert_eq!(ordinary[0]["modalities"]["input_image"], true);
        assert_eq!(ordinary[1]["pricing"]["input"], 999.0);
        server.abort();
    }

    #[tokio::test]
    async fn discovery_versions_explicit_perplexity_only_and_preserves_nvidia_and_xai_paths() {
        use axum::{Json, Router, extract::OriginalUri, http::HeaderMap, routing::get};

        async fn catalog(OriginalUri(uri): OriginalUri, headers: HeaderMap) -> Json<Value> {
            assert_eq!(headers["authorization"], "Bearer synthetic-only");
            let id = match uri.path() {
                "/old/v1/models" => "sonar-versioned",
                "/old/models" => "sonar-custom",
                path => panic!("unexpected path {path}"),
            };
            Json(json!({"data":[{"id":id}]}))
        }

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let root = format!("http://{}/old", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, Router::new().route("/{*path}", get(catalog)))
                .await
                .unwrap();
        });
        let state = AppState {
            pool: sqlx::postgres::PgPoolOptions::new()
                .connect_lazy("postgres://unused@127.0.0.1:1/unused")
                .unwrap(),
            encryption: None,
            secure_cookies: false,
            shutdown: tokio_util::sync::CancellationToken::new(),
        };
        let mut provider = provider_admin::preview(&bridge::perplexity::PROVIDER_PROFILE).unwrap();
        provider.api_key = Some("synthetic-only".into());
        for endpoint in [root.clone(), format!("{root}/v1/")] {
            provider.base_url = endpoint;
            let models = discover_live(&state, &provider, "chat").await.unwrap();
            assert_eq!(models.len(), 1);
            assert_eq!(models[0]["id"], "sonar-versioned");
        }
        provider.catalog_code = None;
        provider.base_url = root.clone();
        let models = discover_live(&state, &provider, "chat").await.unwrap();
        assert_eq!(models.len(), 1);
        assert_eq!(models[0]["id"], "sonar-custom");
        for (profile, endpoint) in [
            (
                &bridge::nvidia::PROVIDER_PROFILE,
                "https://integrate.api.nvidia.com/v1",
            ),
            (&bridge::xai::PROVIDER_PROFILE, "https://api.x.ai/v1"),
        ] {
            let mut configured = provider_admin::preview(profile).unwrap();
            assert_eq!(configured.base_url, endpoint);
            assert_eq!(configured.capabilities(), &["chat"]);
            configured.api_key = Some("synthetic-only".into());
            configured.base_url = format!("{root}/");
            let models = discover_live(&state, &configured, "chat").await.unwrap();
            assert_eq!(models.len(), 1);
            assert_eq!(models[0]["id"], "sonar-custom");
        }
        server.abort();
    }

    #[tokio::test]
    async fn cohere_compatibility_catalog_discovers_only_the_admitted_capability() {
        use axum::{Json, Router, http::HeaderMap, routing::get};

        async fn catalog(headers: HeaderMap) -> Json<Value> {
            assert_eq!(headers["authorization"], "Bearer synthetic-cohere-key");
            Json(json!({"data":[
                {"id":"command-a-reasoning-08-2025","architecture":{
                    "input_modalities":["text"],"output_modalities":["text"]}},
                {"id":"fixture-cohere-embed","architecture":{
                    "input_modalities":["text"],"output_modalities":["embeddings"]}},
                {"id":"fixture-rerank","architecture":{
                    "input_modalities":["text"],"output_modalities":["rankings"]}},
            ]}))
        }

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!(
            "http://{}/compatibility/v1/",
            listener.local_addr().unwrap()
        );
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                Router::new().route("/compatibility/v1/models", get(catalog)),
            )
            .await
            .unwrap();
        });
        let state = AppState {
            pool: sqlx::postgres::PgPoolOptions::new()
                .connect_lazy("postgres://unused@127.0.0.1:1/unused")
                .unwrap(),
            encryption: None,
            secure_cookies: false,
            shutdown: tokio_util::sync::CancellationToken::new(),
        };
        let mut provider = provider_admin::preview(&bridge::cohere::PROVIDER_PROFILE).unwrap();
        assert_eq!(provider.base_url, "https://api.cohere.com/compatibility/v1");
        assert_eq!(provider.capabilities(), &["chat", "embedding"]);
        provider.base_url = url;
        provider.api_key = Some("synthetic-cohere-key".into());
        for (capability, expected) in [
            ("chat", "command-a-reasoning-08-2025"),
            ("embedding", "fixture-cohere-embed"),
        ] {
            let rows = discover_live(&state, &provider, capability).await.unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0]["id"], expected);
            assert_eq!(rows[0]["service_capabilities"], json!([capability]));
        }
        assert!(discover_live(&state, &provider, "rerank").await.is_err());
        server.abort();
    }
}
