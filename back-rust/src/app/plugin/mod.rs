use crate::modules::Module;

mod archive;
mod catalogue;
mod manifest;
mod models;
mod privileges;
pub(crate) mod provider;
#[cfg(test)]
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
