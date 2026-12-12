use crate::modules::Module;

mod datasets;
mod from_execution;
mod from_message;
mod from_source;
pub(crate) mod mcp;
mod models;
mod privileges;
mod process_campaign;
mod repeatability;
mod statistics;
mod sources;
mod routes;
mod work;
pub(crate) mod worker;

pub(crate) use routes::{coexist_routes, routes};

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    ..Module::new("app.lab")
};
