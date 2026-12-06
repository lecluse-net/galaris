use crate::modules::Module;
mod privileges;

pub(crate) const MODULE: Module = Module {
    privileges: privileges::DEFINITIONS,
    ..Module::new("app.dashboard")
};
