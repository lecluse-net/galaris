use crate::modules::Module;

mod models;
mod privileges;

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    enums: models::ENUMS,
    privileges: privileges::DEFINITIONS,
    ..Module::new("app.goal")
};
