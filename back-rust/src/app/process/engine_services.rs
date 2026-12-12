//! Process engine catalogue and diagnostics. Only configured service rows appear
//! in the picker. Health, like Python's registry.get(), uses the exact engine code.
use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use chrono::{DateTime, Utc};
use serde::Serialize;

use crate::{
    bridge::n8n,
    core::{
        authorize,
        http::{ApiError, AppState, localized, timestamp},
        params::stored_values_in,
        user::Actor,
    },
};

const READ: &[&str] = &["PROCESS_READ", "PROCESS_EDIT", "PROCESS_ADMIN"];
const ENGINES: &[&str] = &["galaris", "fake", n8n::SERVICE_CODE];

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/processes/services", get(services))
        .route("/api/processes/services/{service_code}/health", get(health))
}

#[derive(sqlx::FromRow, Serialize)]
struct Service {
    id: i32,
    code: String,
    label: String,
}

async fn services(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Vec<Service>>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, READ).await?;
    Ok(Json(
        sqlx::query_as(
            "SELECT id, code, label FROM public.services WHERE code=ANY($1) ORDER BY label, id",
        )
        .bind(ENGINES)
        .fetch_all(&state.pool)
        .await?,
    ))
}

#[derive(Serialize)]
struct Health {
    service_code: String,
    status: &'static str,
    reachable: bool,
    authenticated: bool,
    supports_cancel: bool,
    cancel_mode: &'static str,
    message: String,
    details: Vec<&'static str>,
    #[serde(serialize_with = "timestamp")]
    checked_at: DateTime<Utc>,
}

async fn health(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(service_code): Path<String>,
) -> Result<Json<Health>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, READ).await?;
    let message = match service_code.as_str() {
        "galaris" => "Durable internal BPMN engine",
        "fake" => localized(
            &headers,
            [
                "Fake process engine available.",
                "Moteur de processus factice disponible.",
                "模拟流程引擎可用。",
            ],
        ),
        n8n::SERVICE_CODE => {
            let result = probe(&state).await?;
            // No session or database connection spans the provider request.
            let mut tx = state.pool.begin().await?;
            actor.lock_grant(&mut tx, &headers, READ).await?;
            tx.commit().await?;
            return Ok(Json(report(&headers, result)));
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

async fn probe(state: &AppState) -> Result<Result<usize, &'static str>, ApiError> {
    // Diagnostic credentials are independent of webhook and callback settings.
    let values = stored_values_in(&state.pool, n8n::API_SETTINGS).await?;
    if values
        .get("PROCESS_N8N_BASE_URL")
        .and_then(Option::as_deref)
        .is_none_or(|url| url.trim().is_empty())
    {
        return Ok(Err("missing_url"));
    }
    let Some(engine) = state
        .encryption
        .as_deref()
        .and_then(|key| n8n::prepare_discovery(key, &values))
    else {
        return Ok(Err("invalid_configuration"));
    };
    Ok(engine.health().await.map_err(|error| error.code))
}

fn report(headers: &HeaderMap, result: Result<usize, &'static str>) -> Health {
    // Never return the configured URL, request headers, or remote response text.
    let message = match result {
        Ok(count) => localized(
            headers,
            [
                "n8n API available; discovered {count} workflow(s).",
                "API n8n disponible ; {count} workflow(s) découvert(s).",
                "n8n API 可用，发现 {count} 个工作流。",
            ],
        )
        .replace("{count}", &count.to_string()),
        Err(code) => localized(
            headers,
            match code {
                "missing_url" => [
                    "The n8n API URL is not configured.",
                    "L’URL de l’API n8n n’est pas configurée.",
                    "未配置 n8n API 地址。",
                ],
                "missing_api_key" => [
                    "The n8n API key is not configured.",
                    "La clé API n8n n’est pas configurée.",
                    "未配置 n8n API 密钥。",
                ],
                "invalid_response" => [
                    "This address did not return an n8n API list response.",
                    "Cette adresse ne renvoie pas une liste de l’API n8n.",
                    "该地址未返回 n8n API 列表。",
                ],
                "unauthorized" => [
                    "n8n rejected the API key.",
                    "n8n a refusé la clé API.",
                    "n8n 拒绝了 API 密钥。",
                ],
                "engine_timeout" => [
                    "The n8n request timed out.",
                    "La requête n8n a expiré.",
                    "请求 n8n 超时。",
                ],
                _ => [
                    "The n8n health check failed.",
                    "Le diagnostic n8n a échoué.",
                    "n8n 健康检查失败。",
                ],
            },
        )
        .to_owned(),
    };
    let error = result.err().map(|code| match code {
        "missing_api_key" | "missing_url" => "not_configured",
        "unexpected_redirect" => "invalid_response",
        other => other,
    });
    Health {
        service_code: n8n::SERVICE_CODE.into(),
        status: if error.is_none() { "healthy" } else { "error" },
        reachable: error != Some("engine_unreachable"),
        authenticated: error != Some("unauthorized"),
        supports_cancel: true,
        cancel_mode: n8n::CANCEL_MODE,
        message,
        details: error.into_iter().collect(),
        checked_at: Utc::now(),
    }
}

#[cfg(test)]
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
            .parse::<DateTime<Utc>>()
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

#[test]
fn process_n8n_reports_distinguish_reachability_authentication_and_configuration() {
    let headers = HeaderMap::new();
    let ok = report(&headers, Ok(2));
    assert!(ok.message.contains('2') && ok.reachable && ok.authenticated);
    assert_eq!(ok.cancel_mode, "best_effort");
    let refused = report(&headers, Err("unauthorized"));
    assert!(refused.reachable && !refused.authenticated);
    let offline = report(&headers, Err("engine_unreachable"));
    assert!(!offline.reachable && offline.authenticated);
    assert_eq!(
        report(&headers, Err("missing_url")).details,
        ["not_configured"]
    );
}
