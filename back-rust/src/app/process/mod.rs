use crate::modules::Module;

mod document_format_migration;
mod models;
mod privileges;

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    actions: &[&document_format_migration::TRANSFER],
    ..Module::new("app.process")
};
