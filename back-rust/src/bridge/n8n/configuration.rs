use std::{collections::BTreeMap, time::Duration};

use axum::{
    Extension, Json, Router,
    extract::State,
    http::HeaderMap,
    routing::{get, post},
};
use serde::Serialize;

use crate::{
    app::process::external_discovery::{Definition, DiscoveryError},
    core::{
        authorize,
        http::{ApiError, AppState},
        params::{reveal_managed_secret, stored_values_in},
        user::Actor,
    },
};

use super::{
    client::Error,
    engine::{Configuration, Engine},
};

const BASE: &str = "PROCESS_N8N_BASE_URL";
const API_KEY: &str = "PROCESS_N8N_API_TOKEN";
const WEBHOOK_BASE: &str = "PROCESS_N8N_WEBHOOK_BASE_URL";
const WEBHOOK_HEADER: &str = "PROCESS_N8N_WEBHOOK_AUTH_HEADER";
const WEBHOOK_TOKEN: &str = "PROCESS_N8N_WEBHOOK_AUTH_TOKEN";
const CALLBACK_BASE: &str = "PROCESS_GALARIS_BASE_URL";
const CALLBACK_HEADER: &str = "PROCESS_N8N_CALLBACK_AUTH_HEADER";
const START_TIMEOUT: &str = "PROCESS_START_TIMEOUT_SECONDS";
const LANGUAGE: &str = "DEFAULT_LANGUAGE";
pub(crate) const API_SETTINGS: &[&str] = &[BASE, API_KEY, START_TIMEOUT];
pub(crate) const EXECUTION_LOOKUP: crate::app::process::ExecutionLookup =
    crate::app::process::ExecutionLookup {
        engine: super::SERVICE_CODE,
        settings: API_SETTINGS,
        fetch: |state, params, workflow, id| {
            Box::pin(async move {
                let unavailable =
                    |error: Error| ApiError::new(axum::http::StatusCode::BAD_GATEWAY, error.code);
                let engine = configuration(state, params, "")
                    .and_then(Engine::new)
                    .map_err(unavailable)?;
                let status = engine
                    .correlated_status(workflow, id)
                    .await
                    .map_err(unavailable)?;
                serde_json::to_value(status)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_owned))
                    .ok_or_else(ApiError::internal)
            })
        },
    };
const DIAGNOSTIC_SETTINGS: &[&str] = &[BASE, API_KEY, START_TIMEOUT, LANGUAGE];
pub(crate) const LAUNCH_SETTINGS: &[&str] = &[
    BASE,
    API_KEY,
    START_TIMEOUT,
    WEBHOOK_BASE,
    WEBHOOK_HEADER,
    WEBHOOK_TOKEN,
    CALLBACK_BASE,
    CALLBACK_HEADER,
];

#[derive(Clone)]
struct AppHost(String);

#[derive(Serialize)]
struct Defaults {
    galaris_base_url: String,
}

#[derive(Serialize)]
struct ConnectionTest {
    ok: bool,
    code: &'static str,
    message: String,
}

pub(crate) fn routes(app_host: String) -> Router<AppState> {
    Router::new()
        .route("/api/n8n/settings", get(defaults))
        .route("/api/n8n/test", post(probe))
        .layer(Extension(AppHost(app_host)))
}

async fn defaults(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Extension(host): Extension<AppHost>,
) -> Result<Json<Defaults>, ApiError> {
    authorize::require_any(
        &state.pool,
        &actor,
        &headers,
        &["PROCESS_CONFIG_ACCESS", "PROCESS_CONFIG_EDIT"],
    )
    .await?;
    Ok(Json(Defaults {
        galaris_base_url: host.0.trim_end_matches('/').into(),
    }))
}

async fn probe(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<ConnectionTest>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, &["PROCESS_CONFIG_EDIT"]).await?;
    // The setup probe should not depend on callback or webhook credentials.
    let rows = stored_values_in(&state.pool, DIAGNOSTIC_SETTINGS).await?;
    let status = match configuration(&state, &rows, "").and_then(Engine::new) {
        Ok(engine) => engine.health().await,
        Err(error) => Err(error),
    };
    let report = match status {
        Ok(count) => ConnectionTest {
            ok: true,
            code: "healthy",
            // Setup reports use the instance language, as on the Python API.
            message: match rows.get(LANGUAGE).and_then(Option::as_deref) {
                Some("fr") => format!("API n8n disponible ; {count} workflow(s) découvert(s)."),
                Some("zh") => format!("n8n API 可用，发现 {count} 个工作流。"),
                _ => format!("n8n API available; discovered {count} workflow(s)."),
            },
        },
        Err(error) => ConnectionTest {
            ok: false,
            // Keep the setup UI's proxy/invalid-response explanation. The
            // transport still rejects redirects and never follows them.
            code: match error.code {
                "unexpected_redirect" => "invalid_response",
                code => code,
            },
            message: String::new(),
        },
    };
    Ok(Json(report))
}

pub(crate) async fn load_configuration(
    state: &AppState,
    app_host: &str,
) -> Result<Configuration, ApiError> {
    let rows = stored_values_in(&state.pool, LAUNCH_SETTINGS).await?;
    configuration(state, &rows, app_host)
        .map_err(|error| ApiError::new(axum::http::StatusCode::SERVICE_UNAVAILABLE, error.code))
}

/// Process owns access and the route. Discovery authenticates to the configured
/// provider without modifying its workflows or persisting their definitions.
pub(crate) fn discover_definitions<'a>(
    state: &'a AppState,
    _app_host: &'a str,
) -> futures_util::future::BoxFuture<'a, Result<Vec<Definition>, DiscoveryError>> {
    Box::pin(async move {
        let rows = stored_values_in(&state.pool, API_SETTINGS)
            .await
            .map_err(|_| DiscoveryError {
                code: "settings_unavailable",
            })?;
        let engine = configuration(state, &rows, "")
            .and_then(Engine::new)
            .map_err(|error| DiscoveryError { code: error.code })?;
        let definitions = engine
            .sync_definitions()
            .await
            .map_err(|error| DiscoveryError { code: error.code })?;
        Ok(definitions
            .into_iter()
            .map(|workflow| Definition {
                engine_process_id: workflow.engine_process_id,
                label: workflow.label,
                description: None,
                active: workflow.active,
            })
            .collect())
    })
}

fn configuration(
    state: &AppState,
    values: &BTreeMap<String, Option<String>>,
    app_host: &str,
) -> Result<Configuration, Error> {
    configuration_with_key(state.encryption.as_deref(), values, app_host)
}

pub(crate) fn prepare_discovery(
    key: &crate::core::params::crypto::Encryption,
    values: &BTreeMap<String, Option<String>>,
) -> Option<Engine> {
    configuration_with_key(Some(key), values, "")
        .and_then(Engine::new)
        .ok()
}

/// Build from the settings bound to the dispatch claim. Neither the workflow
/// nor the caller can supply a webhook origin or choose the callback host.
pub(crate) fn prepare_launch(
    encryption: Option<&crate::core::params::crypto::Encryption>,
    values: &BTreeMap<String, Option<String>>,
    app_host: &str,
) -> Result<Engine, Error> {
    Engine::new(configuration_with_key(encryption, values, app_host)?)
}

fn configuration_with_key(
    key: Option<&crate::core::params::crypto::Encryption>,
    values: &BTreeMap<String, Option<String>>,
    app_host: &str,
) -> Result<Configuration, Error> {
    let value = |name| {
        values
            .get(name)
            .and_then(Option::as_deref)
            .unwrap_or_default()
    };
    let configured = |name, default| {
        values
            .get(name)
            .and_then(Option::as_deref)
            .filter(|value| !value.trim().is_empty())
            .unwrap_or(default)
            .to_owned()
    };
    let secret = |name| -> Result<String, Error> {
        let value = value(name);
        if value.is_empty() {
            return Ok(String::new());
        }
        let encryption = key.ok_or(Error::new("invalid_configuration", false))?;
        reveal_managed_secret(encryption, value)
            .map(|value| value.into_owned())
            .map_err(|_| Error::new("invalid_configuration", false))
    };
    let api_base = value(BASE).trim();
    if api_base.is_empty() {
        return Err(Error::new("missing_url", false));
    }
    let timeout = match value(START_TIMEOUT).trim() {
        "" => Duration::from_secs(15),
        duration => duration
            .parse::<f64>()
            .ok()
            .filter(|seconds| *seconds >= 0.1)
            .and_then(|seconds| Duration::try_from_secs_f64(seconds).ok())
            .ok_or(Error::new("invalid_configuration", false))?,
    };
    Ok(Configuration {
        api_base: api_base.into(),
        api_key: secret(API_KEY)?,
        webhook_base: value(WEBHOOK_BASE).into(),
        webhook_auth_header: configured(WEBHOOK_HEADER, "X-Galaris-Webhook-Token"),
        webhook_auth_token: secret(WEBHOOK_TOKEN)?,
        callback_base: configured(CALLBACK_BASE, app_host),
        callback_auth_header: configured(CALLBACK_HEADER, "X-Galaris-Callback-Token"),
        timeout,
    })
}
