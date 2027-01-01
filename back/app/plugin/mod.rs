mod archive;
mod catalogue;
mod manifest;
mod models;
mod operations;
mod presets;
mod privileges;
mod samples;
mod maintenance;
pub use maintenance::serve_catalogue;
pub use presets::{SERVICE_CATALOGUE, ServiceCatalogue};
pub use presets::{active_contributions, active_file_protocols, document_formats, file_names, preview_matches, DocumentFormat};
pub mod provider;
#[cfg(all(test, galaris_server))]
#[path = "tests/provider_tests.rs"]
pub mod provider_tests;
mod registry;
mod router;

pub fn routes() -> axum::Router<crate::core::http::AppState> {
    router::routes(provider::ProviderPolicy::from_env().cloned())
}

pub use models::MODELS;
pub use privileges::DEFINITIONS as PRIVILEGES;
