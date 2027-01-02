//! Browser registration in the server.
use crate::modules::Module;

#[cfg(not(any(test, galaris_coverage)))]
pub(crate) use galaris_app_browser::*;
#[cfg(any(test, galaris_coverage))]
include!("mod.rs");

mod privileges;

pub(crate) const MODULE: Module = Module {
    privileges: privileges::DEFINITIONS,
    ..Module::new("app.browser")
};
