use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post, put},
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    configured_models,
    provider_admin::{self, CODEX},
    provider_catalog, provider_resources, provider_signed, provider_specialized,
};
use crate::{
    bridge,
    core::{
        authorize,
        http::{ApiError, AppState},
        user::Actor,
    },
};

const PROVIDER_EDIT: &[&str] = provider_admin::EDIT;
const PROVIDER_READ: &[&str] = &["LLM_PROVIDER_ACCESS", "LLM_PROVIDER_EDIT"];
const PROVIDER_AND_MODEL_READ: &[&str] = &[
    "LLM_PROVIDER_ACCESS",
    "LLM_PROVIDER_EDIT",
    "LLM_MODEL_ACCESS",
    "LLM_MODEL_EDIT",
];
const MODEL_READ: &[&str] = &["LLM_MODEL_ACCESS", "LLM_MODEL_EDIT"];
const MODEL_EDIT: &[&str] = configured_models::EDIT;
const MODELS_LIST: &[&str] = &[
    "LLM_MODEL_ACCESS",
    "LLM_MODEL_EDIT",
    "LLM_PROFILE_ACCESS",
    "LLM_PROFILE_EDIT",
    "LLM_CALL_ACCESS",
    "LLM_CALL_CONTROL",
];

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/llm-providers", get(providers).post(create_provider))
        .route("/api/llm-providers/catalog", get(catalog))
        .route("/api/llm-providers/catalog/{code}", put(configure))
        .route(
            "/api/llm-providers/catalog/{code}/resources",
            get(catalog_resources),
        )
        .route("/api/llm-providers/test", post(test_connection))
        .route("/api/llm-providers/fetch-pricing", post(fetch_pricing))
        .route("/api/llm-providers/llms", get(models).post(create_model))
        .route(
            "/api/llm-providers/llms/{id}",
            get(model).put(update_model).delete(delete_model),
        )
        .route(
            "/api/llm-providers/{id}",
            get(provider).put(update_provider).delete(delete_provider),
        )
        .route("/api/llm-providers/{id}/models", get(upstream_models))
        .route("/api/llm-providers/{id}/resources", get(upstream_resources))
        .route(
            "/api/llm-providers/{id}/transcription-models",
            get(transcription_models),
        )
        .route("/api/llm-providers/{id}/models/pull", post(pull_model))
        .route("/api/llm-providers/{id}/models/delete", post(remove_model))
        .route("/api/llm-providers/{id}/quota", get(quota))
        .route("/api/llm-providers/{id}/oauth/device", post(start_device))
        .route(
            "/api/llm-providers/{id}/oauth/device/poll",
            post(poll_device),
        )
        .route(
            "/api/llm-providers/{id}/oauth",
            axum::routing::delete(disconnect),
        )
}

async fn require(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    privileges: &[&str],
) -> Result<(), ApiError> {
    authorize::require_any(&state.pool, actor, headers, privileges).await
}

#[derive(Deserialize)]
struct ProviderList {
    #[serde(default)]
    active_only: bool,
}

async fn providers(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Query(query): Query<ProviderList>,
) -> Result<Json<Vec<Value>>, ApiError> {
    require(&state, &actor, &headers, PROVIDER_AND_MODEL_READ).await?;
    Ok(Json(
        provider_admin::list(&state.pool, query.active_only)
            .await?
            .iter()
            .map(provider_admin::Provider::public)
            .collect(),
    ))
}

async fn provider(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Result<Json<Value>, ApiError> {
    require(&state, &actor, &headers, PROVIDER_READ).await?;
    let mut data = provider_admin::read(&state.pool, id).await?.public();
    data["api_key"] = Value::Null;
    Ok(Json(data))
}

async fn create_provider(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Json(data): Json<provider_admin::Create>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    require(&state, &actor, &headers, PROVIDER_EDIT).await?;
    Ok((
        StatusCode::CREATED,
        Json(
            provider_admin::create(&state, &actor, &headers, data)
                .await?
                .public(),
        ),
    ))
}

async fn update_provider(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Json(data): Json<provider_admin::Update>,
) -> Result<Json<Value>, ApiError> {
    require(&state, &actor, &headers, PROVIDER_EDIT).await?;
    Ok(Json(
        provider_admin::update(&state, &actor, &headers, id, data)
            .await?
            .public(),
    ))
}

async fn delete_provider(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Result<StatusCode, ApiError> {
    require(&state, &actor, &headers, PROVIDER_EDIT).await?;
    provider_admin::delete(&state, &actor, &headers, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn catalog(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    require(&state, &actor, &headers, PROVIDER_AND_MODEL_READ).await?;
    let providers = provider_admin::list(&state.pool, false).await?;
    let mut items: Vec<Value> = provider_catalog::PROFILES.iter().map(|profile| {
        let connection = providers.iter().find(|p| p.catalog_code.as_deref() == Some(profile.code));
        json!({
            "key":format!("catalog:{}",profile.code), "code":profile.code,
            "display_name":profile.display_name, "provider_type":profile.provider_type,
            "auth_type":profile.auth_type, "default_base_url":profile.base_url,
            "token_url":profile.token_url, "documentation_url":profile.documentation_url,
            "icon":profile.icon, "color":profile.color, "api_key_required":profile.auth_type == "api_key",
            "supports_transcription":profile.supports_transcription, "capabilities":profile.capabilities,
            "configuration_fields":profile.configuration_fields, "supports_model_management":false,
            "supports_quota":provider_specialized::has_quota(profile.code),
            "supports_management_key":profile.management_key_url.is_some(),
            "management_key_url":profile.management_key_url, "is_custom":false,
            "connection":connection.map(provider_admin::Provider::public),
            "default_max_concurrent_calls":10,
        })
    }).collect();
    let signed = provider_signed::list(&mut *state.pool.acquire().await?).await?;
    items.extend(signed.iter().map(|profile| {
        let connection = providers
            .iter()
            .find(|p| p.catalog_code.as_deref() == Some(&profile.code));
        provider_signed::catalogue_item(profile, connection.map(provider_admin::Provider::public))
    }));
    items.extend(providers.iter().filter(|p| p.catalog_code.is_none()).map(|p| {
        let local = p.manages_models();
        json!({
            "key":format!("custom:{}",p.id), "code":null,
            "display_name":p.name, "provider_type":p.provider_type,
            "auth_type":if local { "optional_api_key" } else { "api_key" }, "default_base_url":p.base_url,
            "token_url":null, "documentation_url":null, "icon":if local { "dns" } else { "lan" },
            "color":if local { "blue-grey" } else { "grey-8" },
            "api_key_required":!local, "supports_transcription":!local, "capabilities": p.capabilities(),
            "configuration_fields":[], "supports_model_management":local,
            "supports_quota":p.legacy_profile().is_some_and(|profile| provider_specialized::has_quota(profile.code)),
            "supports_management_key":false, "management_key_url":null,
            "is_custom":true, "connection":p.public(), "default_max_concurrent_calls":p.concurrent_calls(),
        })
    }));
    let users: Vec<(i32, String)> = sqlx::query_as(
        "SELECT id, COALESCE(NULLIF(display_name, ''), email) FROM public.users WHERE is_active ORDER BY display_name, email",
    ).fetch_all(&state.pool).await?;
    let users: Vec<Value> = users
        .into_iter()
        .map(|(id, label)| json!({"id":id,"label":label}))
        .collect();
    Ok(Json(
        json!({"items":items,"users":users,"active_user_count":users.len()}),
    ))
}

async fn configure(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(code): Path<String>,
    Json(data): Json<serde_json::Map<String, Value>>,
) -> Result<Json<Value>, ApiError> {
    require(&state, &actor, &headers, PROVIDER_EDIT).await?;
    if data.keys().any(|key| {
        !matches!(
            key.as_str(),
            "api_key"
                | "management_api_key"
                | "is_active"
                | "configuration"
                | "user_id"
                | "subscription_acknowledged"
                | "max_concurrent_calls"
        )
    }) {
        return Err(provider_admin::invalid(
            "Unknown provider configuration field",
        ));
    }
    let data = serde_json::from_value(Value::Object(data)).map_err(|_| {
        // The serialized input can contain credentials. Do not echo it in validation failures.
        provider_admin::invalid("Invalid provider configuration")
    })?;
    Ok(Json(
        provider_admin::configure(&state, &actor, &headers, &code, data)
            .await?
            .public(),
    ))
}

#[derive(Deserialize)]
struct ModelList {
    provider_id: Option<i32>,
}

async fn models(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Query(query): Query<ModelList>,
) -> Result<Json<Vec<Value>>, ApiError> {
    require(&state, &actor, &headers, MODELS_LIST).await?;
    Ok(Json(
        configured_models::list(&state.pool, query.provider_id).await?,
    ))
}

async fn model(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Result<Json<Value>, ApiError> {
    require(&state, &actor, &headers, MODEL_READ).await?;
    Ok(Json(configured_models::read(&state.pool, id).await?))
}

async fn create_model(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Json(patch): Json<configured_models::ModelPatch>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    require(&state, &actor, &headers, MODEL_EDIT).await?;
    Ok((
        StatusCode::CREATED,
        Json(configured_models::create(&state, &actor, &headers, patch).await?),
    ))
}

async fn update_model(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Json(patch): Json<configured_models::ModelPatch>,
) -> Result<Json<Value>, ApiError> {
    require(&state, &actor, &headers, MODEL_EDIT).await?;
    Ok(Json(
        configured_models::update(&state.pool, &actor, &headers, id, patch).await?,
    ))
}

async fn delete_model(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Result<StatusCode, ApiError> {
    require(&state, &actor, &headers, MODEL_EDIT).await?;
    configured_models::delete(&state.pool, &actor, &headers, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct Discovery {
    capability: Option<String>,
    #[serde(default)]
    refresh: bool,
}

fn resources_response(
    p: &provider_admin::Provider,
    capability: &str,
    models: Vec<Value>,
) -> Json<Value> {
    Json(json!({
        "provider_id":(p.id != 0).then_some(p.id), "provider_name":p.name,
        "count":models.len(), "models":models, "supports_model_management":p.manages_models() && capability == "chat",
        "capability":capability,
    }))
}

async fn discovery(
    state: &AppState,
    id: i32,
    capability: &str,
    refresh: bool,
) -> Result<Json<Value>, ApiError> {
    provider_resources::validate_capability(capability)?;
    let p = provider_admin::read(&state.pool, id).await?;
    if !p.is_active {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "The provider is inactive",
        ));
    }
    let models = provider_resources::discover(state, &p, capability, refresh).await?;
    Ok(resources_response(&p, capability, models))
}

async fn upstream_models(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Query(q): Query<Discovery>,
) -> Result<Json<Value>, ApiError> {
    require(&state, &actor, &headers, PROVIDER_AND_MODEL_READ).await?;
    discovery(&state, id, "chat", q.refresh).await
}

async fn upstream_resources(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Query(q): Query<Discovery>,
) -> Result<Json<Value>, ApiError> {
    require(&state, &actor, &headers, PROVIDER_AND_MODEL_READ).await?;
    discovery(
        &state,
        id,
        q.capability.as_deref().unwrap_or("chat"),
        q.refresh,
    )
    .await
}

async fn transcription_models(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Result<Json<Value>, ApiError> {
    require(&state, &actor, &headers, PROVIDER_AND_MODEL_READ).await?;
    discovery(&state, id, "transcription", false).await
}

async fn catalog_resources(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(code): Path<String>,
    Query(q): Query<Discovery>,
) -> Result<Json<Value>, ApiError> {
    require(&state, &actor, &headers, PROVIDER_AND_MODEL_READ).await?;
    let capability = q.capability.as_deref().unwrap_or("chat");
    provider_resources::validate_capability(capability)?;
    if provider_signed::is_signed_code(&code) {
        let profile = provider_signed::resolve(&mut *state.pool.acquire().await?, &code)
            .await?
            .ok_or_else(provider_signed::unavailable)?;
        let provider = match provider_admin::read_catalog(&state.pool, &code).await? {
            Some(provider) if provider.is_active => provider,
            Some(_) => return Err(provider_signed::unavailable()),
            None if !profile.requires_api_key() => provider_admin::signed_preview(&profile)?,
            None => {
                return Err(provider_admin::invalid(
                    "Configure the provider before listing its resources",
                ));
            }
        };
        let models = provider_resources::discover(&state, &provider, capability, q.refresh).await?;
        return Ok(resources_response(&provider, capability, models));
    }
    let profile = provider_catalog::by_code(&code)
        .ok_or_else(|| ApiError::new(StatusCode::BAD_REQUEST, "Unknown provider catalog entry"))?;
    let p = match provider_admin::read_catalog(&state.pool, &code).await? {
        Some(p) => p,
        None if profile.auth_type == "optional_api_key" => provider_admin::preview(profile)?,
        None => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "Configure the provider before listing its resources",
            ));
        }
    };
    let models = provider_resources::discover(&state, &p, capability, q.refresh).await?;
    Ok(resources_response(&p, capability, models))
}

#[derive(Deserialize)]
struct ConnectionTest {
    provider_id: Option<i32>,
    catalog_code: Option<String>,
    base_url: Option<String>,
    provider_type: Option<String>,
    api_key: Option<String>,
    configuration: Option<Value>,
}

async fn test_connection(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Json(data): Json<ConnectionTest>,
) -> Result<Json<Value>, ApiError> {
    require(&state, &actor, &headers, PROVIDER_EDIT).await?;
    let stored = if let Some(id) = data.provider_id {
        Some(provider_admin::read(&state.pool, id).await?)
    } else {
        None
    };
    let stored_signed = stored
        .as_ref()
        .and_then(provider_admin::Provider::signed_code);
    let asked_signed = data
        .catalog_code
        .as_deref()
        .filter(|code| provider_signed::is_signed_code(code));
    if let Some(code) = stored_signed.or(asked_signed) {
        if data
            .catalog_code
            .as_deref()
            .is_some_and(|asked| asked != code)
            || (stored.is_some() && stored_signed != Some(code))
        {
            return Err(provider_signed::unavailable());
        }
        let profile = provider_signed::resolve(&mut *state.pool.acquire().await?, code)
            .await?
            .ok_or_else(provider_signed::unavailable)?;
        if stored.as_ref().is_some_and(|p| {
            !provider_signed::matches_connection(&profile, &p.provider_type, &p.base_url)
        }) || data.base_url.as_deref().is_some_and(|endpoint| {
            !provider_signed::matches_connection(&profile, provider_signed::PROVIDER_TYPE, endpoint)
        }) {
            return Err(provider_signed::unavailable());
        }
        let key = match data.api_key {
            Some(key) if key != "**********" => Some(key),
            _ => provider_admin::credential(
                &state,
                stored.as_ref().and_then(|p| p.api_key.as_deref()),
            )?,
        };
        let count = if profile.requires_api_key()
            && key.as_deref().is_none_or(|key| key.trim().is_empty())
        {
            Err(provider_admin::invalid(
                "The provider credential is missing",
            ))
        } else {
            provider_resources::test(
                &profile.base_url,
                key.as_deref(),
                provider_signed::PROVIDER_TYPE,
                None,
            )
            .await
        };
        let name = stored
            .as_ref()
            .map(|p| p.name.as_str())
            .or(Some(profile.display_name.as_str()));
        return Ok(connection_result(count, name));
    }
    let profile = data
        .catalog_code
        .as_deref()
        .and_then(provider_catalog::by_code)
        .or_else(|| stored.as_ref().and_then(provider_admin::Provider::profile))
        .or_else(|| {
            data.base_url
                .as_deref()
                .and_then(provider_catalog::by_endpoint)
        });
    let raw_base = profile
        .map(|p| p.base_url)
        .or(data.base_url.as_deref())
        .or_else(|| stored.as_ref().map(|p| p.base_url.as_str()))
        .ok_or_else(|| provider_admin::invalid("A provider URL is required"))?;
    let base = if profile.is_some() {
        raw_base.to_owned()
    } else {
        provider_admin::clean_url(raw_base)?
    };
    // Persisted credentials may only be tested against their original endpoint.
    let key = if data.api_key.is_some() {
        data.api_key
    } else if let Some(p) = &stored
        && base == p.base_url
        && profile.map(|p| p.code) == p.legacy_profile().map(|p| p.code)
    {
        provider_admin::credential(&state, p.api_key.as_deref())?
    } else {
        None
    };
    let provider_type = profile
        .map(|p| p.provider_type)
        .or(data.provider_type.as_deref())
        .or_else(|| stored.as_ref().map(|p| p.provider_type.as_str()))
        .unwrap_or("openai_compatible");
    let name = stored
        .as_ref()
        .map(|p| p.name.as_str())
        .or(profile.map(|p| p.display_name));
    let count = if profile.is_some_and(|p| p.code == CODEX) {
        if let Some(p) = &stored {
            bridge::openai::codex::catalog::models(&state, p.id, p.user_id)
                .await
                .map(|data| data.len())
        } else {
            Err(provider_admin::invalid(
                "Configure the ChatGPT subscription first",
            ))
        }
    } else if let Some(profile) = profile.filter(|p| {
        matches!(
            p.code,
            "elevenlabs"
                | "google-cloud-tts"
                | "azure-speech"
                | "byteplus"
                | "sunoapi"
                | "mammouth"
        )
    }) {
        let mut p = provider_admin::preview(profile)?;
        p.configuration = data
            .configuration
            .or_else(|| stored.as_ref().map(|p| p.configuration.clone()))
            .unwrap_or_else(|| json!({}));
        if profile.code == "mammouth" {
            match provider_specialized::mammouth(&base, "chat").await {
                Ok(data) => provider_specialized::verify_mammouth(&base, key.as_deref(), &data)
                    .await
                    .map(|()| data.len()),
                Err(error) => Err(error),
            }
        } else {
            provider_specialized::resources(&p, key.as_deref(), profile.capabilities[0])
                .await
                .map(|data| data.len())
        }
    } else if profile.is_some_and(|p| p.code == "openrouter") {
        match provider_specialized::verify_openrouter(&base, key.as_deref()).await {
            Ok(()) => {
                provider_resources::test(&base, key.as_deref(), provider_type, Some("openrouter"))
                    .await
            }
            Err(error) => Err(error),
        }
    } else {
        provider_resources::test(
            &base,
            key.as_deref(),
            provider_type,
            profile.map(|p| p.code),
        )
        .await
    };
    Ok(connection_result(count, name))
}

fn connection_result(count: Result<usize, ApiError>, name: Option<&str>) -> Json<Value> {
    Json(match count {
        Ok(count) => {
            json!({"success":true,"message":"Connection successful","provider_name":name.unwrap_or("LLM provider"),"models_count":count,"error_details":null})
        }
        Err(_) => {
            json!({"success":false,"message":"Could not connect to the provider","provider_name":null,"models_count":null,"error_details":"The endpoint or credential could not be verified"})
        }
    })
}

#[derive(Deserialize)]
struct Pricing {
    model_id: Option<String>,
}

async fn fetch_pricing(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Json(data): Json<Pricing>,
) -> Result<Json<Value>, ApiError> {
    require(
        &state,
        &actor,
        &headers,
        &["LLM_PROVIDER_EDIT", "LLM_MODEL_EDIT"],
    )
    .await?;
    let id = data
        .model_id
        .as_deref()
        .filter(|id| !id.is_empty())
        .ok_or_else(|| ApiError::new(StatusCode::BAD_REQUEST, "A model identifier is required"))?;
    let mut metadata = Value::Null;
    for p in provider_admin::list(&state.pool, false).await? {
        metadata = provider_resources::metadata(&p, id).await?;
        if !metadata.is_null() {
            break;
        }
    }
    Ok(Json(json!({
        "cost_per_input_token":metadata["pricing"]["input"],
        "cost_per_cached_input_token":metadata["pricing"]["cached_input"],
        "cost_per_output_token":metadata["pricing"]["output"], "modalities":metadata["modalities"],
    })))
}

#[derive(Deserialize)]
struct Manage {
    model_name: String,
}

async fn pull_model(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Json(request): Json<Manage>,
) -> Result<Json<Value>, ApiError> {
    require(&state, &actor, &headers, PROVIDER_EDIT).await?;
    manage(&state, id, request, true).await
}

async fn remove_model(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Json(request): Json<Manage>,
) -> Result<Json<Value>, ApiError> {
    require(&state, &actor, &headers, PROVIDER_EDIT).await?;
    manage(&state, id, request, false).await
}

async fn manage(
    state: &AppState,
    id: i32,
    data: Manage,
    pull: bool,
) -> Result<Json<Value>, ApiError> {
    let p = provider_admin::read(&state.pool, id).await?;
    provider_resources::manage(state, &p, &data.model_name, pull).await?;
    Ok(Json(json!({
        "success":true,"model_name":data.model_name,"provider_id":p.id,"provider_name":p.name,
        "message":if pull { "Model installed" } else { "Model deleted" },
    })))
}

async fn quota(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Result<Json<Value>, ApiError> {
    require(&state, &actor, &headers, PROVIDER_READ).await?;
    let p = provider_admin::read(&state.pool, id).await?;
    Ok(Json(provider_specialized::quota(&state, &p).await?))
}

async fn start_device(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Result<Json<Value>, ApiError> {
    require(&state, &actor, &headers, PROVIDER_EDIT).await?;
    Ok(Json(
        bridge::openai::codex::catalog::start(&state, id, actor.user.id).await?,
    ))
}

async fn poll_device(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Json(payload): Json<bridge::openai::codex::catalog::DevicePoll>,
) -> Result<Json<Value>, ApiError> {
    require(&state, &actor, &headers, PROVIDER_EDIT).await?;
    Ok(Json(
        bridge::openai::codex::catalog::poll(&state, id, actor.user.id, actor.role_id, payload).await?,
    ))
}

async fn disconnect(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Result<StatusCode, ApiError> {
    require(&state, &actor, &headers, PROVIDER_EDIT).await?;
    bridge::openai::codex::catalog::disconnect(&state, id, actor.user.id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests;
