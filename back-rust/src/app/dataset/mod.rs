use crate::modules::Module;
mod privileges;
mod router;

pub(crate) use router::routes;

pub(crate) const MODULE: Module = Module {
    privileges: privileges::DEFINITIONS,
    ..Module::new("app.dataset")
};
