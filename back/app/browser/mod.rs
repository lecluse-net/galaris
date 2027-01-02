use axum::{Json, Router, extract::State, http::HeaderMap, routing::get};
use serde::Serialize;

use crate::app::connection;
use crate::core::{
    authorize,
    http::{ApiError, AppState},
    user::Actor,
};

mod network;
mod render;
pub use render::{render_browser, settings};
pub mod search;
pub mod session;
pub mod tools;
pub mod ports;
#[cfg(test)]
mod tests;

pub fn routes() -> Router<AppState> {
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

pub const TOOL_INVENTORY: &str = include_str!("tools.json");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserError {
    InvalidRequest(&'static str),
    Forbidden,
    Unavailable(&'static str),
    Protocol(&'static str),
    Storage,
}
