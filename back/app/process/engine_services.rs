//! Process engine catalogue and diagnostics. Only configured service rows appear
//! in the picker. Health, like Python's registry.get(), uses the exact engine code.
use crate::core::authorize::ActorGrants as _;
use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use chrono::Utc;
use super::capabilities::external::Health;

use crate::{
    app::process::capabilities::engines::{self as engines, EngineReference},
    app::process::capabilities::external as adapter,
    core::{
        authorize,
        http::{ApiError, AppState, localized},
        user::Actor,
    },
};

const READ: &[&str] = &["PROCESS_READ", "PROCESS_EDIT", "PROCESS_ADMIN"];
pub(super) fn engines() -> [&'static str; 3] { ["galaris", "fake", adapter::service_code()] }

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/processes/services", get(services))
        .route("/api/processes/services/{service_code}/health", get(health))
}

async fn services(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Vec<EngineReference>>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, READ).await?;
    Ok(Json(engines::references(&state.pool, &engines()).await?))
}

async fn health(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(service_code): Path<String>,
) -> Result<Json<Health>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, READ).await?;
    let message = match service_code.as_str() {
        "galaris" => "Galaris process engine",
        "fake" => localized(
            &headers,
            [
                "Fake process engine available.",
                "Moteur de processus factice disponible.",
                "模拟流程引擎可用。",
            ],
        ),
        code if adapter::supports(code) => {
            let result = adapter::HEALTH.emit((&state, &headers)).await.map_err(|_| ApiError::internal())??;
            // No session or database connection spans the provider request.
            let mut tx = state.pool.begin().await?;
            actor.lock_grant(&mut tx, &headers, READ).await?;
            tx.commit().await?;
            return Ok(Json(result));
        }
        _ => {
            let prefix = localized(
                &headers,
                [
                    "Process engine is not configured:",
                    "Moteur de processus non configuré :",
                    "流程引擎未配置：",
                ],
            );
            return Err(ApiError::new(
                StatusCode::NOT_FOUND,
                format!("{prefix} {service_code}"),
            ));
        }
    };
    Ok(Json(Health {
        service_code,
        status: "healthy",
        reachable: true,
        authenticated: true,
        supports_cancel: true,
        cancel_mode: "supported",
        message: message.to_owned(),
        details: Vec::new(),
        checked_at: Utc::now(),
    }))
}

#[cfg(all(test, galaris_server))]
pub(super) async fn verify(
    pool: &sqlx::PgPool,
    client: &reqwest::Client,
    api: &str,
    owner: &str,
    denied: &str,
) {
    use serde_json::{Value, json};

    let get = |path: &str, token: &str| {
        client
            .get(format!("{api}/{path}"))
            .bearer_auth(token)
            .header("Accept-Language", "fr")
            .send()
    };
    for path in ["processes/services", "processes/services/n8n/health"] {
        assert_eq!(
            get(path, denied).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
    }
    let expected = sqlx::query_scalar::<_, Value>(
        "SELECT jsonb_build_object('id',id,'code',code,'label',label)
         FROM public.services WHERE code IN ('galaris','fake','n8n') ORDER BY label,id",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    let response = get("processes/services", owner).await.unwrap();
    assert_eq!(response.json::<Value>().await.unwrap(), json!(expected));
    let health = get("processes/services/galaris/health", owner)
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(health["status"], "healthy");
    assert_eq!(health["service_code"], "galaris");
    assert_eq!(health["cancel_mode"], "supported");
    assert_eq!(health["details"], json!([]));
    assert!(
        health["checked_at"]
            .as_str()
            .unwrap()
            .parse::<chrono::DateTime<Utc>>()
            .is_ok()
    );
    assert_eq!(
        get("processes/services/N8N/health", owner)
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    let fake = get("processes/services/fake/health", owner)
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(fake["message"], "Moteur de processus factice disponible.");
}
