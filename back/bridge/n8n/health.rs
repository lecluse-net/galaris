use super::configuration;
use crate::{app::process::capabilities::external::Health, core::{http::{AppState, ApiError, localized},params::stored_values_in}};
use chrono::Utc;
use axum::http::HeaderMap;

pub(super) async fn check(state: &AppState, headers: &HeaderMap) -> Result<Health, ApiError> {
    Ok(report(headers, probe(state).await?))
}

async fn probe(state: &AppState) -> Result<Result<usize, &'static str>, ApiError> {
    // Diagnostic credentials are independent of webhook and callback settings.
    let values = stored_values_in(&state.pool, configuration::API_SETTINGS).await?;
    if values
        .get("PROCESS_N8N_BASE_URL")
        .and_then(Option::as_deref)
        .is_none_or(|url| url.trim().is_empty())
    {
        return Ok(Err("missing_url"));
    }
    let Some(engine) = state.encryption.as_deref().and_then(|key| configuration::prepare_discovery(key, &values))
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
        service_code: super::SERVICE_CODE.into(),
        status: if error.is_none() { "healthy" } else { "error" },
        reachable: error != Some("engine_unreachable"),
        authenticated: error != Some("unauthorized"),
        supports_cancel: true,
        cancel_mode: "best_effort",
        message,
        details: error.into_iter().collect(),
        checked_at: Utc::now(),
    }
}

#[cfg(test)]
include!("tests/health.rs");
