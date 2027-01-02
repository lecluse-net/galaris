use crate::modules::Module;
use galaris_bridge_matrix::protocol;
mod directory;
pub(crate) mod voice;
mod incoming;
mod response;
pub(crate) use response::{admitted_binding, admitted_room_binding, reply_to_admitted};
#[cfg(test)]
pub(crate) use incoming::account_binding;
use incoming::active_identity;
pub(crate) use incoming::{receive_connection, subscribe};
pub(crate) use directory::{query, download};

pub(crate) const MODULE: Module = Module::new("bridge.matrix");
