use crate::modules::Module;

mod hangup;
mod history;
pub(crate) mod history_notice;
mod legacy_service_migration;
mod models;
pub(crate) mod ownership;
mod privileges;
pub(crate) mod realtime;
pub(crate) mod response_gate;
pub(crate) use history::routes as history_routes;
pub(crate) use legacy_service_migration::migrate_legacy_service;

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    ..Module::new("app.voice")
};
