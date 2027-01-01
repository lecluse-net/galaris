//! External catalogue discovery. This does not register or execute workflows.

use axum::{
    Extension, Json, Router,
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    routing::post,
};
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};

use crate::core::{
    http::{ApiError, AppState, localized},
    user::Actor,
};

#[derive(Serialize)]
pub struct Definition {
    pub engine_process_id: String,
    pub label: String,
    pub description: Option<String>,
    pub active: bool,
}

/// A bounded diagnostic code from the bridge, never a remote response body.
pub struct DiscoveryError {
    pub code: &'static str,
}

#[derive(Clone, Copy)]
pub struct DefinitionDiscovery {
    pub service_code: &'static str,
    pub discover: for<'a> fn(
        &'a AppState,
        &'a str,
    ) -> BoxFuture<'a, Result<Vec<Definition>, DiscoveryError>>,
}

#[derive(Clone)]
struct Discoveries {
    app_host: String,
    providers: Vec<DefinitionDiscovery>,
}

pub fn routes(
    providers: Vec<DefinitionDiscovery>,
    app_host: String,
) -> Router<AppState> {
    Router::new()
        .route("/api/processes/definitions/sync", post(sync))
        .layer(Extension(Discoveries {
            providers,
            app_host,
        }))
}

#[derive(Deserialize)]
struct SyncRequest {
    service_code: Option<String>,
}

async fn sync(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Query(request): Query<SyncRequest>,
    Extension(discoveries): Extension<Discoveries>,
) -> Result<Json<Vec<Definition>>, ApiError> {
    // Both privileges must apply to the authenticated role in the same
    // snapshot. Do not retain a database connection during provider I/O.
    let mut tx = state
        .pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .await?;
    let (global, admin) = super::run_access::Grants::read(&mut tx, &actor).await?.management();
    if !admin {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            localized(
                &headers,
                [
                    "Missing privilege: ['PROCESS_ADMIN']",
                    "Privilège manquant : ['PROCESS_ADMIN']",
                    "缺少权限：['PROCESS_ADMIN']",
                ],
            ),
        ));
    }
    if !global {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Global Agent management is required",
        ));
    }
    tx.commit().await?;

    let code = request
        .service_code
        .as_deref()
        .filter(|code| !code.is_empty())
        .unwrap_or_else(|| crate::app::process::capabilities::external::service_code());
    // Neither built-in engine maintains a remote catalogue.
    if matches!(code, "galaris" | "fake") {
        return Ok(Json(Vec::new()));
    }
    let provider = discoveries
        .providers
        .iter()
        .find(|provider| provider.service_code == code)
        .ok_or_else(|| {
            let prefix = localized(
                &headers,
                [
                    "Process engine is not configured:",
                    "Moteur de processus non configuré :",
                    "流程引擎未配置：",
                ],
            );
            ApiError::new(StatusCode::BAD_GATEWAY, format!("{prefix} {code}"))
        })?;
    (provider.discover)(&state, &discoveries.app_host)
        .await
        .map(Json)
        .map_err(|error| {
            ApiError::new(StatusCode::BAD_GATEWAY, error_detail(error.code, &headers))
        })
}

fn error_detail(code: &str, headers: &HeaderMap) -> &'static str {
    localized(
        headers,
        match code {
            "missing_url" => [
                "The process engine API URL is not configured.",
                "L’URL de l’API du moteur de processus n’est pas configurée.",
                "未配置流程引擎 API 地址。",
            ],
            "missing_api_key" => [
                "The process engine API key is not configured.",
                "La clé de l’API du moteur de processus n’est pas configurée.",
                "未配置流程引擎 API 密钥。",
            ],
            "invalid_configuration" | "invalid_api_url" => [
                "The process engine configuration is invalid.",
                "La configuration du moteur de processus est invalide.",
                "流程引擎配置无效。",
            ],
            "unauthorized" => [
                "The process engine rejected the configured credentials.",
                "Le moteur de processus a refusé les identifiants configurés.",
                "流程引擎拒绝了配置的凭据。",
            ],
            "engine_timeout" => [
                "Process engine connection timed out.",
                "La connexion au moteur de processus a expiré.",
                "连接流程引擎超时。",
            ],
            _ => [
                "Process workflow discovery failed.",
                "La découverte des workflows a échoué.",
                "无法发现流程工作流。",
            ],
        },
    )
}

#[cfg(all(test, galaris_server))]
#[path = "tests/external_discovery/mod.rs"]
mod tests;
