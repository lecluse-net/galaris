use crate::modules::Module;

mod archive;
mod catalogue;
mod manifest;
mod models;
mod operations;
mod presets;
mod preview;
mod privileges;
mod samples;
mod maintenance;
pub(crate) use maintenance::serve_catalogue;
pub(crate) use presets::{active_contributions, active_file_protocols};
pub(crate) mod provider;
#[cfg(test)]
pub(crate) mod provider_tests;
mod registry;
mod router;

pub(crate) fn coexist_routes() -> axum::Router<crate::core::http::AppState> {
    router::configured_routes(provider::ProviderPolicy::from_env().cloned(), true)
}

pub(crate) fn routes() -> axum::Router<crate::core::http::AppState> {
    router::routes(provider::ProviderPolicy::from_env().cloned())
}

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    ..Module::new("app.plugin")
};
