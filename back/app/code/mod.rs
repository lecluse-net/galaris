use crate::modules::Module;

pub(crate) mod checkout;
mod editor_configuration;
mod editor;
pub(crate) use editor::launch_routes;
pub(crate) use editor::lifecycle::serve;
pub(crate) use editor_configuration::{invalidate_editor_sessions, lock_editor_runtime};
mod models;
mod privileges;
mod repositories;
pub(crate) mod resources;
pub(crate) mod presentation;
pub(crate) use repositories::{coexist_routes, routes};

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    ..Module::new("app.code")
};
