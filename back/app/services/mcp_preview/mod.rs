//! Non-persistent administrator diagnostics and human-prepared candidates.
use super::{definition_update, external_mcp::probe, management_read};
#[cfg(test)]
use crate::core::crypto::Encryption;
#[cfg(test)]
use probe::{diagnose, stdio_report};
use crate::core::{
    authorize,
    http::{ApiError, AppState, localized},
    user::Actor,
};
use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    routing::post,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::LazyLock,
    time::Instant,
};

pub(super) mod candidates;
#[cfg(test)]
#[path = "../tests/mcp_preview/mod.rs"]
mod tests;

type Params = BTreeMap<String, Option<String>>;
const EDIT: &[&str] = &["SERVICE_EDIT"];

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/services/mcp-candidates", post(candidates::prepare))
        .route("/api/services/test-mcp", post(test))
}

pub(super) fn text(headers: &HeaderMap, key: &str) -> String {
    static MESSAGES: LazyLock<BTreeMap<String, [String; 3]>> = LazyLock::new(|| {
        serde_json::from_str(include_str!("messages.json")).expect("MCP messages")
    });
    let translations = &MESSAGES[key];
    localized(headers, translations.each_ref().map(String::as_str)).into()
}

fn not_found(headers: &HeaderMap, id: i32) -> String {
    text(headers, "tool_not_found").replace("${service_id}", &id.to_string())
}
fn denied() -> ApiError {
    ApiError::new(StatusCode::FORBIDDEN, "Forbidden")
}
fn invalid(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        text(headers, "invalid_tool_definition"),
    )
}

#[derive(Deserialize)]
pub(in crate::app::services) struct Input {
    pub service_id: Option<i32>,
    pub code: String,
    pub mcp_config: Value,
    #[serde(default)]
    pub params: Params,
}

async fn test(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Json(input): Json<Input>,
) -> Result<Json<Value>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, EDIT).await?;
    if !input.mcp_config.is_object()
        || definition_update::normalize(json!({"mcp_config":input.mcp_config})).is_err()
    {
        return Err(invalid(&headers));
    }
    let previous = if let Some(id) = input.service_id {
        match management_read::preview_configuration(&state.pool, id).await? {
            management_read::Edit::Missing => {
                return Ok(Json(
                    json!({"success":false,"message":not_found(&headers,id),"tested_at":null,"duration_ms":0,"truncated":false,"failure_kind":null,"diagnostics":[],"tools":[]}),
                ));
            }
            management_read::Edit::ReadOnly => return Err(denied()),
            management_read::Edit::Allowed(config) => config,
        }
    } else {
        if !management_read::can_edit_service(&input.code, true) {
            return Err(denied());
        }
        Value::Null
    };
    let value = probe::service(&state, &headers, &input, &previous).await?;
    authorize::require_any(&state.pool, &actor, &headers, EDIT).await?;
    Ok(Json(value))
}
