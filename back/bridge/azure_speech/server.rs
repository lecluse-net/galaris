use crate::modules::Module;

#[cfg(not(any(test, galaris_coverage)))]
pub(crate) use galaris_bridge_azure_speech::*;
#[cfg(any(test, galaris_coverage))]
include!("mod.rs");

pub(crate) const MODULE: Module = Module::new("bridge.azure_speech");
