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
            // Opening the connections page can trigger a probe per row.
            // Bound the queue and the network phase under the same deadline.
            static PROBES: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);
            let probe = async {
                let _permit = PROBES.acquire().await.map_err(|_| sftp::ReadError::Busy)?;
                transport::helper_version(credentials, active).await
            };
            let result = tokio::time::timeout(std::time::Duration::from_secs(12), probe)
                .await
                .unwrap_or(Err(sftp::ReadError::Timeout));
            helper_status(host, result)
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
    // Both currently registered Console-enabled harnesses use the internal
    // executor when its explicit local host parameter selects it.
    let in_use = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM public.connection_params p
          JOIN public.connections c ON c.id=p.connection_id AND c.active
          JOIN public.services s ON s.id=c.service_id AND s.code='console'
          JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
          WHERE p.param_name='host' AND p.param_value='ssh-executor'
            AND a.agent_driver IN ('internal','claude_embedded'))",
    )
    .fetch_one(&state.pool)
    .await?;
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
mod tests {
    use super::*;

    #[test]
    fn software_distinguishes_unreachable_missing_and_legacy_helpers() {
        let remote = Some("example.invalid");
        let embedded = Some("ssh-executor");
        assert_eq!(helper_status(remote, Err(sftp::ReadError::Timeout)), "unknown");
        assert_eq!(helper_status(remote, Ok(None)), "missing");
        assert_eq!(helper_status(remote, Ok(Some("2".into()))), "outdated");
        assert_eq!(helper_status(embedded, Ok(Some("2".into()))), "current");
        assert_eq!(helper_status(remote, Ok(Some("3".into()))), "current");
    }

    #[tokio::test]
    async fn console_requires_login_before_executor_access_ssh_or_configuration_changes() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/api/console", listener.local_addr().unwrap());
        let router = routes().with_state(AppState {
            pool: sqlx::postgres::PgPoolOptions::new()
                .connect_lazy_with(sqlx::postgres::PgConnectOptions::new()),
            encryption: None,
            secure_cookies: false,
            shutdown: tokio_util::sync::CancellationToken::new(),
        });
        let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let transport = crate::app::llm::rig::provider_transport().unwrap();
        let client = transport.inner().unwrap();
        use reqwest::Method;
        for (method, path, expected) in [
            (Method::GET, "executor/status", StatusCode::UNAUTHORIZED),
            (Method::GET, "executor/availability", StatusCode::UNAUTHORIZED),
            (Method::POST, "executor/action", StatusCode::UNAUTHORIZED),
            (Method::POST, "host-key/scan", StatusCode::UNAUTHORIZED),
            (Method::GET, "connections/7/software", StatusCode::UNAUTHORIZED),
            (Method::POST, "connections/7/test", StatusCode::UNAUTHORIZED),
            (Method::POST, "connections/7/generate-key", StatusCode::UNAUTHORIZED),
            (Method::POST, "connections/7/install-helper", StatusCode::UNAUTHORIZED),
            (Method::POST, "connections/7/install-editor", StatusCode::UNAUTHORIZED),
            (Method::DELETE, "connections/7/helper", StatusCode::UNAUTHORIZED),
            (Method::POST, "embedded/provision", StatusCode::UNAUTHORIZED),
        ] {
            let response = client
                .request(method, format!("{base}/{path}"))
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), expected, "{path}");
        }
        task.abort();
    }
}
