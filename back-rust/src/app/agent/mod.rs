use crate::modules::Module;

pub(crate) mod contracts;
pub(crate) mod decision;
pub(crate) mod dialogue;
pub(crate) mod directory;
pub(crate) mod inference;
mod models;
pub(crate) mod policy;
mod privileges;
pub(crate) mod structured_output;

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    ..Module::new("app.agent")
};
