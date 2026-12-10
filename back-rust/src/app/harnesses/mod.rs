use crate::modules::Module;

mod catalogue;
pub(crate) mod configuration;
mod dbadmin;
mod models;
mod privileges;
mod router;

pub(crate) use configuration::driver_catalogue;
pub(crate) use router::routes;

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    actions: &[&dbadmin::ARCHIVE_HERMES],
    reconcilers: &[&dbadmin::RETIRE_ASSIGNMENTS],
    privileges: privileges::DEFINITIONS,
    ..Module::new("app.harnesses")
};
