use crate::modules::Module;

pub(crate) const TOOL_INVENTORY: &str = include_str!("tools.json");
pub(crate) mod tools;

mod admission;
mod analysis_transport;
pub(crate) use analysis_transport::{DescriptionInput, describe};
#[cfg(target_os="linux")]
pub(crate) mod analysis;
pub(crate) use galaris_app_multimedia::contracts;
mod coordinator;
#[cfg(not(test))]
use galaris_app_multimedia::download;
#[cfg(test)]
use galaris_app_multimedia::transport;
#[cfg(test)]
mod download;
mod durable_principal;
mod models;
mod native_effects;
mod permit;
pub(crate) mod provider;
pub(crate) mod router;
mod store;

pub(crate) use admission::inspect_generation;
pub(crate) use store::authorize_generation;
pub(crate) use durable_principal::{
    admit_managed_in, generation_available_in, generation_offers_in, managed_model_in, principal_configuration,
    replay_managed_in, serve_generations,
};
pub(crate) use store::{ResultView, RunError};

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    ..Module::new("app.multimedia")
};

#[cfg(test)]
mod tests;

pub(crate) mod mcp_port;
