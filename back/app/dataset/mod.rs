use crate::modules::Module;
mod privileges;
use galaris_app_dataset::input;
mod router;

pub(crate) use router::routes;

pub(crate) const MODULE: Module = Module {
    privileges: privileges::DEFINITIONS,
    ..Module::new("app.dataset")
};
