mod client;
mod configuration;
mod engine;
mod health;

mod requests;
pub use requests::subscribe;
use configuration::{discover_definitions, settings, test_connection};
use engine::SERVICE_CODE;
use crate::app::process::{ExecutionLookup, external_discovery};
#[cfg(test)]
use configuration::{LAUNCH_SETTINGS, prepare_launch};

pub fn engine_settings(host: String) -> axum::Router<crate::core::http::AppState> {
    axum::Router::new()
        .route("/api/n8n/settings", settings(host))
        .route("/api/n8n/test", test_connection())
}

pub fn execution_lookup() -> ExecutionLookup {
    configuration::EXECUTION_LOOKUP
}

pub fn discovery_routes(host: String) -> axum::Router<crate::core::http::AppState> {
    external_discovery::routes(
        vec![external_discovery::DefinitionDiscovery {
            service_code: SERVICE_CODE,
            discover: discover_definitions,
        }],
        host,
    )
}


#[cfg(test)]
mod tests;

/// Integration tests temporarily point the shared disposable database at
/// their own local provider. Keep these fixtures isolated from one another.
#[cfg(test)]
pub static TEST_SETTINGS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub const MODULE_NAME: &str = "bridge.n8n";
