use crate::modules::Module;

mod models;
mod privileges;
mod repeatability;
mod routes;

pub(crate) use routes::routes;

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    ..Module::new("app.lab")
};
