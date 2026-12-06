use crate::modules::Module;

mod models;

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    ..Module::new("app.documentation")
};
