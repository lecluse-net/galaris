use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    routing::{delete, get, post},
};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::{
    app::connection,
    core::{
        authorize,
        http::{ApiError, AppState},
        user::Actor,
    },
};

use super::{keys, manager, native, sftp, transport};

const EDIT_CONNECTION: &[&str] = &["CONNECTION_EDIT"];
const CONSOLE_READ: &[&str] = &["CONSOLE_ACCESS", "CONSOLE_ADMIN"];
const EXECUTOR_OPERATIONS: &[&str] = &[
    "health",
    "status",
    "list_users",
    "user_usage",
    "list_sessions",
    "rotate_key",
    "enable_user",
    "disable_user",
    "stop_session",
    "cleanup_partials",
    "cleanup_caches",
    "recycle",
];

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/console/host-key/scan", post(scan))
        .route("/api/console/connections/{id}/test", post(test_connection))
        .route("/api/console/connections/{id}/software", get(software))
        .route("/api/console/executor/availability", get(availability))
        .route("/api/console/executor/status", get(executor_status))
        .route("/api/console/executor/action", post(executor_action))
        .route(
            "/api/console/connections/{id}/generate-key",
            post(generate_key),
        )
        .route(
            "/api/console/connections/{id}/install-helper",
            post(install_helper),
        )
        .route(
            "/api/console/connections/{id}/helper",
            delete(remove_helper),
        )
        .route(
            "/api/console/connections/{id}/install-editor",
            post(install_editor),
        )
        .route("/api/console/embedded/provision", post(provision_embedded))
}

fn invalid(message: &'static str) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, message)
}

#[derive(Deserialize)]
struct Host {
    host: String,
    #[serde(default = "ssh_port")]
    port: std::num::NonZeroU16,
}

fn ssh_port() -> std::num::NonZeroU16 {
    std::num::NonZeroU16::new(22).unwrap()
}

#[derive(Deserialize)]
struct Agent {
    agent_id: i32,
}

async fn provision_embedded(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Json(body): Json<Agent>,
) -> Result<Json<Value>, ApiError> {
    super::provision::embedded(&state, &actor, &headers, body.agent_id)
        .await
        .map(Json)
}

async fn scan(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Json(target): Json<Host>,
) -> Result<Json<Value>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, EDIT_CONNECTION).await?;
    if !sftp::valid_host(&target.host) {
        return Err(invalid("Invalid SSH hostname or port"));
    }
    let (key, fingerprint) = sftp::scan_host(target.host.clone(), target.port.get())
        .await
        .map_err(|_| {
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                "The SSH host key could not be retrieved",
            )
        })?;
    Ok(Json(
        json!({"host":target.host,"port":target.port,"key":key,"fingerprint":fingerprint}),
    ))
}

async fn generate_key(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Result<Json<Value>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, EDIT_CONNECTION).await?;
    let (private, public) = keys::generate().ok_or_else(ApiError::internal)?;
    connection::store_console_private_key(&state, &actor, &headers, id, private).await?;
    Ok(Json(json!({"connection_id":id,"public_key":public})))
}

async fn test_connection(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Result<Json<Value>, ApiError> {
    let values = connection::managed_console(&state, &actor, &headers, id).await?;
    let credentials =
        transport::credentials(&values, state.encryption.as_deref()).map_err(invalid)?;
    let active = native::active(&state.pool, id, &credentials, state.encryption.as_deref()).await?;
    Ok(Json(
        json!({"connection_id":id,"status":transport::status(credentials, active).await}),
    ))
}

/// Generic connection probes receive the values already scoped by Connection.
/// A malformed account is distinct from a reachable but unhealthy endpoint.
pub(crate) async fn test_saved_connection(
    state: &AppState,
    id: i32,
    values: &connection::runtime::ConnectionValues,
) -> Option<bool> {
    let encryption = state.encryption.as_deref();
    let credentials = transport::credentials(values, encryption).ok()?;
    let active = native::active(&state.pool, id, &credentials, encryption).await.ok()?;
    Some(transport::status(credentials, active).await.connected())
}

async fn software(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Result<Json<Value>, ApiError> {
    let values = connection::managed_console(&state, &actor, &headers, id).await?;
    let encryption = state.encryption.as_deref();
    let value = |key| {
        values
            .effective_value(key, encryption)
            .ok()
            .flatten()
            .filter(|v| !v.trim().is_empty())
    };
    let raw_host = value("host");
    let host = raw_host.as_deref().map(str::trim);
    let mut editor = host.map(|host| {
        host == "ssh-executor"
            || (value("code_runtime_port").is_some() && value("code_runtime_token").is_some())
    });
    let helper = match transport::credentials(&values, encryption) {
        Ok(credentials) => {
            let active = native::active(&state.pool, id, &credentials, encryption).await?;
            if active.is_some() {
                editor = Some(true);
            }
            helper_status(host, transport::helper_version(credentials, active).await)
        }
        Err(_) => "unknown",
    };
    Ok(Json(json!({"helper":helper, "editor_configured":editor})))
}

fn helper_status(
    host: Option<&str>,
    probe: Result<Option<String>, sftp::ReadError>,
) -> &'static str {
    match probe {
        Ok(Some(version)) if version == "3" || (version == "2" && host == Some("ssh-executor")) => {
            "current"
        }
        Ok(Some(_)) => "outdated",
        Ok(None) => "missing",
        Err(_) => "unknown",
    }
}

async fn availability(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, CONSOLE_READ).await?;
    let in_use = manager::embedded_enabled() && super::accounts::embedded_in_use(&state.pool).await?;
    Ok(Json(json!({"in_use":in_use})))
}

async fn require_global(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    privileges: &[&str],
) -> Result<(), ApiError> {
    authorize::require_any(&state.pool, actor, headers, privileges).await?;
    if !authorize::check_any(&state.pool, actor, &["AGENT_MANAGE_ALL"]).await? {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Global Agent management is required",
        ));
    }
    Ok(())
}

async fn executor_status(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    require_global(&state, &actor, &headers, CONSOLE_READ).await?;
    Ok(Json(match manager::request("status", &Map::new()).await {
        Ok(result) => json!({"ok":true,"result":result,"error":""}),
        Err(error) => json!({"ok":false,"result":{},"error":error.detail()}),
    }))
}

#[derive(Deserialize)]
struct ExecutorAction {
    operation: String,
    #[serde(default)]
    payload: Map<String, Value>,
}

async fn executor_action(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Json(body): Json<ExecutorAction>,
) -> Result<Json<Value>, ApiError> {
    require_global(&state, &actor, &headers, &["CONSOLE_ADMIN"]).await?;
    if !EXECUTOR_OPERATIONS.contains(&body.operation.as_str()) {
        // Provisioning is not accepted through this generic admin endpoint.
        // It must use the scoped Console account provisioning workflow.
        return Err(invalid("Unsupported executor operation"));
    }
    let result = manager::request(&body.operation, &body.payload)
        .await
        .map_err(|error| ApiError::new(StatusCode::BAD_GATEWAY, error.detail()))?;
    Ok(Json(json!({"ok":true,"result":result,"error":""})))
}

async fn install_helper(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Result<Json<Value>, ApiError> {
    super::deployment::install(&state, &actor, &headers, id, false, false)
        .await
        .map(Json)
}

async fn remove_helper(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Result<StatusCode, ApiError> {
    super::deployment::remove(&state, &actor, &headers, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct EditorOptions {
    upgrade: Option<String>,
}

async fn install_editor(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Query(options): Query<EditorOptions>,
) -> Result<Json<Value>, ApiError> {
    let upgrade = crate::core::http::query_flag(options.upgrade.as_deref())?.unwrap_or(false);
    super::deployment::install(&state, &actor, &headers, id, true, upgrade)
        .await
        .map(Json)
}

#[cfg(test)]
#[path = "tests/router/mod.rs"]
mod tests;
