use crate::modules::Module;

#[cfg(not(any(test, galaris_coverage)))]
pub(crate) use galaris_bridge_systemone::*;
#[cfg(any(test, galaris_coverage))]
#[path = "mod.rs"]
mod protocol;
#[cfg(any(test, galaris_coverage))]
pub(crate) use protocol::*;

pub(crate) const MODULE: Module = Module::new("bridge.systemone");
