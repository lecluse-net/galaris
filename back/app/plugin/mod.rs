use crate::modules::Module;

mod archive;
mod catalogue;
mod manifest;
mod models;
mod operations;
mod presets;
mod privileges;
mod samples;
mod maintenance;
pub(crate) use maintenance::serve_catalogue;
pub(crate) use presets::{active_contributions, active_file_protocols, document_formats, file_names, preview_matches, DocumentFormat};
pub(crate) mod provider;
#[cfg(test)]
#[path = "tests/provider_tests.rs"]
pub(crate) mod provider_tests;
mod registry;
mod router;

pub(crate) fn routes() -> axum::Router<crate::core::http::AppState> {
    router::routes(provider::ProviderPolicy::from_env().cloned())
}

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    ..Module::new("app.plugin")
};
