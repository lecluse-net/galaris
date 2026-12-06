use crate::modules::Module;

pub(crate) mod claude;
pub(crate) mod claude_execution;
pub(crate) mod checkpoint;

pub(crate) const MODULE: Module = Module::new("app.harness");
