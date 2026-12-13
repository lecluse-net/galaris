use crate::modules::Module;

pub(crate) const MODULE: Module = Module::new("bridge.one_bot");

mod directory;
pub(crate) use directory::{directory, admitted_binding, proof, reply, reply_to_admitted, routes};
