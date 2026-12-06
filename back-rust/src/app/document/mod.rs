use crate::modules::Module;

mod format_migration;
mod models;
mod privilege_migration;
mod privileges;

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    actions: &[
        &privilege_migration::PRESERVE,
        &privilege_migration::RESTORE,
        &format_migration::TRANSFER,
    ],
    ..Module::new("app.document")
};
