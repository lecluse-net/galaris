use crate::modules::Module;

pub(crate) mod inbound;
pub(crate) mod live;
mod outbound;
pub(crate) mod polling;

pub(crate) const MODULE: Module = Module::new("bridge.telegram");
