use crate::modules::Module;

pub(crate) const MODULE: Module = Module::new("bridge.one_bot");

mod directory;
pub(crate) use directory::{
    MAX_FILE_BYTES, SessionProof, admitted_binding, archive_identity, directory,
    directory_with_proof, download, proof, reply, reply_to_admitted, routes,
};
