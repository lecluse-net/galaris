use crate::modules::Module;

pub(crate) mod contracts;
pub(crate) mod decision;
pub(crate) mod events;
pub(crate) mod inference;
pub(crate) mod structured_output;
pub(crate) use crate::bridge::claude_agent as claude;
pub(crate) use crate::bridge::claude_agent::execution as claude_execution;
pub(crate) mod checkpoint;
pub(crate) mod native_skills;

pub(crate) const MODULE: Module = Module::new("app.harness");
