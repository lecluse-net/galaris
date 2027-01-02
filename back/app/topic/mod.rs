use crate::modules::Module;

pub(crate) mod round_requests;
mod catalogue;
pub(crate) mod change;
mod content;
mod edit;
pub(crate) mod projections;
mod models;
mod privileges;
use galaris_app_topic::read;
pub(crate) mod resources;
mod router;
pub(crate) mod tools;

pub(crate) use edit::ensure_memory;
pub(crate) use read::{lock_existing, lock_projection, shortlist};
pub(crate) use resources::browse_files;
pub(crate) use router::routes;

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    ..Module::new("app.topic")
};

pub(crate) const TOOL_INVENTORY: &str = include_str!("tools.json");
