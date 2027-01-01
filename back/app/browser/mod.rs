use axum::{Json, Router, extract::State, http::HeaderMap, routing::get};
use serde::Serialize;

use crate::{
    app::connection,
    core::{
        authorize,
        http::{ApiError, AppState},
        user::Actor,
    },
    modules::Module,
};

mod network;
mod render;
pub(crate) use render::{render_browser,settings};
pub(crate) mod search;
pub(crate) mod session;
pub(crate) mod tools;
mod privileges;
#[cfg(test)]
mod tests;

pub(crate) const MODULE: Module = Module {
    privileges: privileges::DEFINITIONS,
    ..Module::new("app.browser")
};

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/browser/status", get(status))
        .route(
            "/api/browser/network/authorize",
            axum::routing::post(network::authorize),
        )
}

#[derive(Serialize)]
struct BrowserStatus {
    enabled: bool,
}

async fn status(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<BrowserStatus>, ApiError> {
    authorize::require_any(
        &state.pool,
        &actor,
        &headers,
        &["BROWSER_CONFIG_ACCESS", "BROWSER_CONFIG_EDIT"],
    )
    .await?;
    Ok(Json(BrowserStatus {
        enabled: connection::has_any_active_tool_connection(&state.pool, "browser").await?,
    }))
}

pub(crate) const TOOL_INVENTORY: &str = include_str!("tools.json");
