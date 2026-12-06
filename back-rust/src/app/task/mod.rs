use crate::modules::Module;

pub(crate) mod execution;
pub(crate) mod inference;
mod models;
mod native_control;
mod native_create;
mod native_plan;
pub(crate) mod native_router;
pub(crate) mod native_text;
mod privileges;

pub(crate) use native_text::{LaunchError, chat_admission};

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    enums: models::ENUMS,
    privileges: privileges::DEFINITIONS,
    ..Module::new("app.task")
};
