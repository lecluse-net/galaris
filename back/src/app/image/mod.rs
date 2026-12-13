use crate::modules::Module;
pub(crate) mod dimensions;
pub(crate) mod analysis;
pub(crate) mod generation;
pub(crate) mod native;
#[cfg(target_os = "linux")]
pub(crate) mod pdf;

pub(crate) const MODULE: Module = Module::new("app.image");
