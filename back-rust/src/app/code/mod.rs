use crate::modules::Module;

pub(crate) mod checkout;
mod editor_configuration;
pub(crate) use editor_configuration::{invalidate_editor_sessions, lock_editor_runtime};
mod models;
mod privileges;
mod repositories;
pub(crate) use repositories::routes;

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    ..Module::new("app.code")
};
