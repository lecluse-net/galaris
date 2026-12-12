pub(crate) mod archive;
use crate::modules::Module;

pub(crate) const MODULE: Module = Module::new("bridge.whatsapp");

mod receive;
mod verification;
pub(crate) use verification::routes;
