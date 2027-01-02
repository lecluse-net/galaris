use crate::modules::Module;

pub(crate) mod round_requests;
use galaris_app_lab::catalogue;
mod datasets;
mod from_execution;
mod from_message;
mod from_source;
pub(crate) mod mcp;
mod models;
pub(crate) mod operations;
mod privileges;
mod process_campaign;
pub(crate) mod process_retention;
#[cfg(test)]
pub(crate) use process_campaign::worker::step as step_campaign;
mod repeatability;
mod statistics;
mod sources;
mod routes;
pub(crate) mod scheduler;
mod work;
pub(crate) mod worker;

pub(crate) use routes::routes;

// Historical clients use these literal prefixes for the generic Lab routes.
pub(crate) const PUBLIC_ALIASES: &[(&str, &str)] = &[
    ("/api/evaluation/dispatcher/", "/api/evaluation/{mechanism}/"),
    ("/api/evaluation/planner/", "/api/evaluation/{mechanism}/"),
    ("/api/evaluation/memory_extraction/", "/api/evaluation/{mechanism}/"),
    ("/api/evaluation/topic-classification/", "/api/evaluation/{mechanism}/"),
];

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    ..Module::new("app.lab")
};

pub(crate) mod tools;
pub(crate) const TOOL_INVENTORY: &str = include_str!("tools.json");

pub(crate) mod access;

pub(crate) mod execution_port;
