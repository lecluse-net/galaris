use crate::modules::Module;

pub(crate) mod inbound;
pub(crate) mod live;
pub(crate) use live::check_connection;
mod outbound;
pub(crate) mod polling;

pub(crate) const MODULE: Module = Module::new("bridge.telegram");
