use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post, put},
};
use serde::Deserialize;
use serde_json::{Value, json};

mod personal;
mod quota;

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

pub(crate) fn chatgpt_routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/llm-providers/catalog/openai-codex/concurrency",
            put(set_capacity),
        )
        .route(
            "/api/llm/me/chatgpt",
            get(personal_chatgpt).put(set_consent),
        )
}

async fn personal_chatgpt(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Option<Value>>, ApiError> {
    actor.require_web_session(&headers)?;
    let own = provider_admin::personal_chatgpt(&state.pool, actor.user.id).await?;
    Ok(Json(own.as_ref().map(provider_admin::Provider::public)))
}

#[derive(Deserialize)]
struct Consent {
    subscription_acknowledged: bool,
}

async fn set_consent(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    body: Result<Json<Consent>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    actor.require_web_session(&headers)?;
    let Json(consent) = body.map_err(|_| provider_admin::invalid("Invalid ChatGPT consent"))?;
    Ok(Json(
        provider_admin::set_consent(&state, &actor, &headers, consent.subscription_acknowledged)
            .await?
            .public(),
    ))
}

#[derive(Deserialize)]
struct Capacity {
    max_concurrent_calls: i32,
}

async fn set_capacity(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    body: Result<Json<Capacity>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    require(&state, &actor, &headers, PROVIDER_EDIT).await?;
    let Json(data) = body.map_err(|_| provider_admin::invalid("Invalid concurrency limit"))?;
    let limit = data.max_concurrent_calls;
    if limit < 0 {
        return Err(provider_admin::invalid("Invalid concurrency limit"));
    }
    let mut tx = state.pool.begin().await?;
    actor.lock_grant(&mut tx, &headers, PROVIDER_EDIT).await?;
    super::provider_capacity::configure(&mut tx, limit).await?;
    tx.commit().await?;
    Ok(Json(json!({"max_concurrent_calls": limit})))
}

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/llm-providers/catalog", get(catalog))
        .route("/api/llm-providers", get(providers).post(create_provider))
        .route("/api/llm-providers/catalog/{code}", put(configure))
        .route(
            "/api/llm-providers/catalog/{code}/resources",
            get(catalog_resources),
        )
        .route("/api/llm-providers/fetch-pricing", post(fetch_pricing))
        .route("/api/llm-providers/test", post(test_connection))
        .route("/api/llm-providers/{id}/quota", get(quota::read))
        .route(
            "/api/llm-providers/{id}/oauth",
            axum::routing::delete(disconnect),
        )
        .route("/api/llm-providers/{id}/models/pull", post(pull_model))
        .route("/api/llm-providers/{id}/models/delete", post(remove_model))
        .route("/api/llm-providers/{id}/models", get(upstream_models))
        .route("/api/llm-providers/{id}/resources", get(upstream_resources))
        .route(
            "/api/llm-providers/{id}/transcription-models",
            get(transcription_models),
        )
        .route(
            "/api/llm-providers/{id}",
            get(provider).put(update_provider).delete(delete_provider),
        )
        .route("/api/llm-providers/llms", get(models).post(create_model))
        .route(
            "/api/llm-providers/llms/{id}",
            get(model).put(update_model).delete(delete_model),
        )
        .route("/api/llm-providers/{id}/oauth/device", post(start_device))
        .route(
            "/api/llm-providers/{id}/oauth/device/poll",
            post(poll_device),
        )
}

fn provider_failure(
    status: StatusCode,
    code: &str,
    message: &str,
    relogin: bool,
) -> (StatusCode, Json<Value>) {
    (
        status,
        Json(json!({"detail":{
            "message":message, "code":code, "relogin_required":relogin,
        }})),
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
    let rows = provider_admin::list(&state.pool, query.active_only).await?;
    let mut result = Vec::with_capacity(rows.len());
    for row in rows {
        result.push(provider_response(row)?);
    }
    Ok(Json(result))
}

fn provider_response(row: provider_admin::Provider) -> Result<Value, ApiError> {
    let mut data = row.public();
    configured_models::normalize_dates(&mut data)?;
    Ok(data)
}

async fn provider(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Result<Json<Value>, ApiError> {
    require(&state, &actor, &headers, PROVIDER_READ).await?;
    let row = provider_admin::find(&state.pool, id)
        .await?
        .ok_or_else(|| provider_admin::missing(&headers, id))?;
    let mut data = provider_response(row)?;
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
    let row = provider_admin::create(&state, &actor, &headers, data).await?;
    Ok((StatusCode::CREATED, Json(provider_response(row)?)))
}

async fn update_provider(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Json(data): Json<provider_admin::Update>,
) -> Result<Json<Value>, ApiError> {
    require(&state, &actor, &headers, PROVIDER_EDIT).await?;
    let row = provider_admin::update(&state, &actor, &headers, id, data).await?;
    Ok(Json(provider_response(row)?))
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
        let connection = providers.iter().find(|p| p.catalog_code.as_deref() == Some(profile.code)
            && (profile.code != CODEX || (p.user_id == Some(actor.user.id) && p.personal_present())));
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
        let decision = p.provider_type == "decision";
        let optional_key = local || decision;
        json!({
            "key":format!("custom:{}",p.id), "code":null,
            "display_name":p.name, "provider_type":p.provider_type,
            "auth_type":if optional_key { "optional_api_key" } else { "api_key" }, "default_base_url":p.base_url,
            "token_url":null, "documentation_url":null, "icon":if local { "dns" } else if decision { "alt_route" } else { "lan" },
            "color":if local { "blue-grey" } else { "grey-8" },
            "api_key_required":!optional_key, "supports_transcription":!local && !decision, "capabilities": p.capabilities(),
            "configuration_fields":[], "supports_model_management":local,
            "supports_quota":p.legacy_profile().is_some_and(|profile| provider_specialized::has_quota(profile.code)),
            "supports_management_key":false, "management_key_url":null,
            "is_custom":true, "connection":p.public(), "default_max_concurrent_calls":p.concurrent_calls(),
        })
    }));
    personal::catalogue(&state, &actor, &providers, items).await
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
    let row = provider_admin::configure(&state, &actor, &headers, &code, data).await?;
    Ok(Json(provider_response(row)?))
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
    Ok(Json(
        configured_models::read(&state.pool, id, &headers).await?,
    ))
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

// Never keep an authorization transaction open across a provider round trip.
// Validate the selected account and the reader again before returning data.
async fn confirm_read(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    privileges: &[&str],
    selected: &provider_admin::Provider,
) -> Result<(), ApiError> {
    let mut tx = state.pool.begin().await?;
    if let Some(code) = selected.signed_code() {
        provider_signed::fence(&mut tx, code).await?;
        provider_signed::resolve(&mut tx, code)
            .await?
            .filter(|profile| {
                provider_signed::matches_connection(
                    profile,
                    &selected.provider_type,
                    &selected.base_url,
                )
            })
            .ok_or_else(provider_signed::unavailable)?;
    }
    actor.lock_grant(&mut tx, headers, privileges).await?;
    if selected.id > 0 {
        let mut current = provider_admin::lock(&mut tx, headers, selected.id).await?;
        // The Codex adapter checks the exact credential that obtained the
        // response, including a legitimate refresh after HTTP 401.
        if selected.catalog_code.as_deref() == Some(CODEX)
            && current.oauth_credentials != selected.oauth_credentials
            && let (Some(a), Some(b)) = (
                current.oauth_credentials.as_deref(),
                selected.oauth_credentials.as_deref(),
            )
            && crate::bridge::openai::codex::same_account(provider_admin::encryption(state)?, a, b)
        {
            current.oauth_credentials = selected.oauth_credentials.clone();
            current.updated_at = selected.updated_at;
        }
        if &current != selected {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "The provider changed during discovery",
            ));
        }
    }
    tx.commit().await?;
    Ok(())
}

async fn discovery(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    id: i32,
    capability: &str,
    refresh: bool,
) -> Result<Json<Value>, ApiError> {
    provider_resources::validate_capability(capability)?;
    let p = provider_admin::find(&state.pool, id)
        .await?
        .ok_or_else(|| provider_admin::missing(headers, id))?;
    // An ordinary connection may be inspected before activation, without
    // admitting inference or enabling model management.
    if !p.is_active && (p.catalog_code.as_deref() == Some(CODEX) || p.signed_code().is_some()) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "The provider is inactive",
        ));
    }
    let models = provider_resources::discover(state, &p, capability, refresh).await?;
    confirm_read(state, actor, headers, PROVIDER_AND_MODEL_READ, &p).await?;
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
    discovery(&state, &actor, &headers, id, "chat", q.refresh).await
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
        &actor,
        &headers,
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
    discovery(&state, &actor, &headers, id, "transcription", false).await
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
        let provider = match provider_admin::read_catalog(&state.pool, &code, actor.user.id).await?
        {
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
        confirm_read(&state, &actor, &headers, PROVIDER_AND_MODEL_READ, &provider).await?;
        return Ok(resources_response(&provider, capability, models));
    }
    let profile = provider_catalog::by_code(&code)
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Fournisseur inconnu"))?;
    let p = match provider_admin::read_catalog(&state.pool, &code, actor.user.id).await? {
        Some(p) => p,
        None if profile.auth_type == "optional_api_key" => provider_admin::preview(profile)?,
        None if code == CODEX => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                crate::core::http::localized(
                    &headers,
                    [
                        "Connect your ChatGPT account in My profile to use a ChatGPT model",
                        "Connectez votre compte ChatGPT dans Mon profil pour utiliser un modèle ChatGPT",
                        "请在个人资料中连接 ChatGPT 账号以使用 ChatGPT 模型",
                    ],
                ),
            ));
        }
        None => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                format!(
                    "{} doit être configuré avant de consulter ses ressources",
                    profile.display_name
                ),
            ));
        }
    };
    let models = provider_resources::discover(&state, &p, capability, q.refresh).await?;
    confirm_read(&state, &actor, &headers, PROVIDER_AND_MODEL_READ, &p).await?;
    // A catalogue preview identifies the public profile, even when discovery
    // ran against a saved connection with an account-specific name.
    let Json(mut response) = resources_response(&p, capability, models);
    response["provider_id"] = Value::Null;
    response["provider_name"] = json!(profile.display_name);
    Ok(Json(response))
}

#[derive(Deserialize)]
struct ConnectionTest {
    provider_id: Option<i32>,
    catalog_code: Option<String>,
    base_url: Option<String>,
    provider_type: Option<String>,
    api_key: Option<String>,
    configuration: Option<Value>,
    decision_model: Option<String>,
}

async fn test_connection(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Json(data): Json<ConnectionTest>,
) -> Result<Json<Value>, ApiError> {
    require(&state, &actor, &headers, PROVIDER_EDIT).await?;
    let stored = if let Some(id) = data.provider_id {
        Some(
            provider_admin::find(&state.pool, id)
                .await?
                .ok_or_else(|| provider_admin::missing(&headers, id))?,
        )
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
        return Ok(connection_result(&headers, count, name));
    }
    let requested_type = data
        .provider_type
        .as_deref()
        .or_else(|| stored.as_ref().map(|p| p.provider_type.as_str()));
    let profile = data
        .catalog_code
        .as_deref()
        .and_then(provider_catalog::by_code)
        .or_else(|| stored.as_ref().and_then(provider_admin::Provider::profile))
        .or_else(|| {
            data.base_url
                .as_deref()
                .filter(|_| requested_type != Some("decision"))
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
    let key = if let Some(key) = data
        .api_key
        .filter(|key| !key.is_empty() && key != "**********")
    {
        Some(key)
    } else if let Some(p) = &stored
        && base == p.base_url
        && (requested_type == Some("decision")) == (p.provider_type == "decision")
        && profile.map(|p| p.code) == p.legacy_profile().map(|p| p.code)
    {
        provider_admin::credential(&state, p.api_key.as_deref())?
    } else {
        None
    };
    let provider_type = profile
        .map(|p| p.provider_type)
        .or(requested_type)
        .unwrap_or("openai_compatible");
    if provider_type == "decision" {
        let result = provider_resources::test_decision(
            &base,
            key.as_deref(),
            data.decision_model.as_deref(),
        )
        .await;
        return Ok(match result {
            Ok(model) => {
                let message = crate::core::http::localized(
                    &headers,
                    [
                        &format!("Received a valid decision from {model}."),
                        &format!("Décision valide reçue de {model}."),
                        &format!("已收到来自 {model} 的有效决策。"),
                    ],
                )
                .to_owned();
                Json(
                    json!({"success":true,"message":message,"provider_name":stored.as_ref().map(|p| &p.name),
                            "models_count":null,"error_details":null}),
                )
            }
            Err(_) => {
                let message = crate::core::http::localized(
                    &headers,
                    [
                        "No valid decision received. Check the URL, key and model identifier.",
                        "Aucune décision valide reçue. Vérifiez l’URL, la clé et l’identifiant du modèle.",
                        "未收到有效决策，请检查网址、密钥和模型标识符。",
                    ],
                );
                Json(
                    json!({"success":false,"message":message,"provider_name":null,
                            "models_count":null,"error_details":null}),
                )
            }
        });
    }
    let name = profile.map(|p| p.display_name);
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
    Ok(connection_result(&headers, count, name))
}

fn connection_result(
    headers: &HeaderMap,
    count: Result<usize, ApiError>,
    name: Option<&str>,
) -> Json<Value> {
    let name = name.unwrap_or("LLM provider");
    Json(match count {
        Ok(count) => {
            let message = crate::core::http::localized(
                headers,
                [
                    &format!("Connected successfully to {name}"),
                    &format!("Connexion réussie à {name}"),
                    &format!("已成功连接到 {name}"),
                ],
            )
            .to_owned();
            json!({"success":true,"message":message,"provider_name":name,"models_count":count,"error_details":null})
        }
        Err(_) => {
            let message = crate::core::http::localized(
                headers,
                ["Connection failed", "Échec de la connexion", "连接失败"],
            );
            json!({"success":false,"message":message,"provider_name":null,"models_count":null,"error_details":"The endpoint or credential could not be verified"})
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
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                crate::core::http::localized(
                    &headers,
                    [
                        "model_id is required",
                        "Le champ model_id est obligatoire",
                        "必须提供 model_id",
                    ],
                ),
            )
        })?;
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
    manage(&state, &headers, id, request, true).await
}

async fn remove_model(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Json(request): Json<Manage>,
) -> Result<Json<Value>, ApiError> {
    require(&state, &actor, &headers, PROVIDER_EDIT).await?;
    manage(&state, &headers, id, request, false).await
}

async fn manage(
    state: &AppState,
    headers: &HeaderMap,
    id: i32,
    data: Manage,
    pull: bool,
) -> Result<Json<Value>, ApiError> {
    let p = provider_admin::find(&state.pool, id)
        .await?
        .ok_or_else(|| provider_admin::missing(headers, id))?;
    if !p.is_active || !p.manages_models() {
        let label = if !p.is_active {
            [
                "Provider {} is inactive",
                "Le fournisseur {} est inactif",
                "提供商 {} 未启用",
            ]
        } else if pull {
            [
                "Provider {} does not support model installation",
                "Le fournisseur {} ne prend pas en charge l’installation de modèles",
                "提供商 {} 不支持安装模型",
            ]
        } else {
            [
                "Provider {} does not support model deletion",
                "Le fournisseur {} ne prend pas en charge la suppression de modèles",
                "提供商 {} 不支持删除模型",
            ]
        };
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            crate::core::http::localized(headers, label).replace("{}", &p.name),
        ));
    }
    provider_resources::manage(state, &p, &data.model_name, pull).await?;
    let template = crate::core::http::localized(
        headers,
        if pull {
            [
                "Model ${model_name} installed successfully",
                "Modèle ${model_name} installé avec succès",
                "模型 ${model_name} 安装成功",
            ]
        } else {
            [
                "Model ${model_name} deleted successfully",
                "Modèle ${model_name} supprimé avec succès",
                "模型 ${model_name} 删除成功",
            ]
        },
    );
    Ok(Json(json!({
        "success":true,"model_name":data.model_name,"provider_id":p.id,"provider_name":p.name,
        "message":template.replace("${model_name}", &data.model_name),
    })))
}

async fn start_device(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    payload: Option<Json<bridge::openai::codex::catalog::DeviceStart>>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    actor.require_web_session(&headers)?;
    let owner = payload.and_then(|body| body.0.on_behalf_of);
    let reply = bridge::openai::codex::catalog::start(&state, id, &actor, &headers, owner).await;
    device_reply(&state, &actor, &headers, id, owner, reply).await
}

async fn poll_device(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Json(payload): Json<bridge::openai::codex::catalog::DevicePoll>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    actor.require_web_session(&headers)?;
    let owner = payload.on_behalf_of;
    let reply = bridge::openai::codex::catalog::poll(&state, id, &actor, &headers, payload).await;
    device_reply(&state, &actor, &headers, id, owner, reply).await
}

fn wrong_owner(headers: &HeaderMap) -> (StatusCode, Json<Value>) {
    provider_failure(
        StatusCode::FORBIDDEN,
        "subscription_user_mismatch",
        crate::core::http::localized(
            headers,
            [
                "This ChatGPT subscription is reserved for its Galaris owner. Use an OpenAI API provider for other users",
                "Cet abonnement ChatGPT est réservé à son titulaire Galaris. Utilisez un fournisseur OpenAI API pour les autres utilisateurs",
                "此 ChatGPT 订阅仅限其 Galaris 所有者使用。",
            ],
        ),
        false,
    )
}

async fn device_reply(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    id: i32,
    owner: Option<i32>,
    reply: Result<Value, ApiError>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    use crate::core::http::localized;
    let error = match reply {
        Ok(body) => return Ok((StatusCode::OK, Json(body))),
        Err(error) => error,
    };
    match error.status() {
        StatusCode::CONFLICT => Ok(provider_failure(
            StatusCode::CONFLICT,
            "device_code_expired",
            localized(
                headers,
                [
                    "The login code expired or was rejected.",
                    "Le code de connexion a expiré ou a été refusé.",
                    "登录码已过期或被拒绝。",
                ],
            ),
            false,
        )),
        StatusCode::TOO_MANY_REQUESTS => Ok(provider_failure(
            StatusCode::TOO_MANY_REQUESTS,
            "codex_oauth_rate_limited",
            localized(
                headers,
                [
                    "OpenAI is temporarily limiting login requests. Try again shortly.",
                    "OpenAI limite temporairement les demandes de connexion. Réessayez dans quelques instants.",
                    "OpenAI 暂时限制了登录请求，请稍后重试。",
                ],
            ),
            false,
        )),
        StatusCode::FORBIDDEN => {
            let editor = authorize::check_any(&state.pool, actor, PROVIDER_EDIT).await?;
            let missing = || {
                provider_failure(
                    StatusCode::NOT_FOUND,
                    "provider_not_found",
                    &provider_admin::missing_message(headers, id),
                    false,
                )
            };
            let Some(provider) = provider_admin::find(&state.pool, id).await? else {
                return Ok(missing());
            };
            if !editor
                && (owner.is_some()
                    || provider.catalog_code.as_deref() != Some(CODEX)
                    || (provider.user_id.is_none() && provider.chatgpt_configured))
            {
                return Ok(missing());
            }
            if provider.catalog_code.as_deref() != Some(CODEX) {
                return Ok(provider_failure(
                    StatusCode::BAD_REQUEST,
                    "provider_authentication_unsupported",
                    "This provider does not expose device authentication.",
                    false,
                ));
            }
            Ok(wrong_owner(headers))
        }
        _ => Err(error),
    }
}

async fn disconnect(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Result<axum::response::Response, ApiError> {
    use axum::response::IntoResponse;
    actor.require_web_session(&headers)?;
    let mut tx = state.pool.begin().await?;
    actor.lock_web_session(&mut tx, &headers).await?;
    let editor = authorize::lock_any(&mut tx, actor.user.id, actor.role_id, PROVIDER_EDIT).await?;
    let account: Option<(Option<String>, Option<i32>, bool)> = sqlx::query_as(
        "SELECT catalog_code,user_id,chatgpt_configured FROM public.llm_providers
         WHERE id=$1 AND deleted_at IS NULL FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    let missing = || {
        provider_failure(
            StatusCode::NOT_FOUND,
            "provider_not_found",
            &provider_admin::missing_message(&headers, id),
            false,
        )
        .into_response()
    };
    let Some((code, owner, configured)) = account else {
        return Ok(missing());
    };
    if code.as_deref() != Some(CODEX) {
        return Ok(if editor {
            provider_failure(
                StatusCode::BAD_REQUEST,
                "provider_authentication_unsupported",
                "This provider does not expose device authentication.",
                false,
            )
            .into_response()
        } else {
            missing()
        });
    }
    if owner.is_none() && configured {
        if !editor {
            return Ok(missing());
        }
    } else if owner != Some(actor.user.id) {
        return Ok(wrong_owner(&headers).into_response());
    }
    bridge::openai::codex::catalog::disconnect(&mut tx, id, actor.user.id, editor).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[cfg(test)]
mod tests;
