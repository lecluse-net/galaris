use crate::modules::Module;

mod models;
mod privileges;

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    ..Module::new("app.file_share")
};
