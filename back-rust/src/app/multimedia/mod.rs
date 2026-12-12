use crate::modules::Module;

mod admission;
mod analysis_transport;
#[cfg(target_os="linux")]
pub(crate) mod analysis;
pub(crate) mod contracts;
mod coordinator;
mod download;
mod durable_principal;
mod models;
mod native_effects;
mod permit;
pub(crate) mod provider;
pub(crate) mod router;
mod store;

pub(crate) use admission::{inspect_generation, ResultView, visible_lookup_available_in, visible_lookup_in};
pub(crate) use durable_principal::serve_managed_principal;

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    ..Module::new("app.multimedia")
};

#[cfg(test)]
mod tests;
