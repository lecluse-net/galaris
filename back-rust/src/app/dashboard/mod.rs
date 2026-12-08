use crate::modules::Module;
mod calendar;
mod privileges;
mod router;
mod service;

pub(crate) use router::routes;

pub(crate) const MODULE: Module = Module {
    privileges: privileges::DEFINITIONS,
    ..Module::new("app.dashboard")
};
