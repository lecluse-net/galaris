use crate::modules::Module;

mod catalogue;
pub(crate) mod configuration;
mod models;
mod privileges;
mod router;

pub(crate) use catalogue::list_admin_harness_options;
pub(crate) use configuration::driver_catalogue;
pub(crate) use router::routes;

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    ..Module::new("app.harnesses")
};
