use crate::modules::Module;

pub(crate) const MODULE: Module = Module::new("bridge.one_bot");

use galaris_bridge_one_bot::files;
mod directory;
pub(crate) use directory::{
    admitted_binding, archive_identity, directory,
    directory_with_proof, download, proof, reply, reply_to_admitted, reverse_socket,
};
