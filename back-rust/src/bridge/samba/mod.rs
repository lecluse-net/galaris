use crate::modules::Module;

pub(crate) const MODULE: Module = Module::new("bridge.samba");

mod client;
pub(crate) use client::Client;
