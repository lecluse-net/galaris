use crate::modules::Module;
mod directory;
pub(crate) use directory::{query, download};

pub(crate) const MODULE: Module = Module::new("bridge.matrix");
