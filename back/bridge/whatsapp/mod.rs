pub(crate) mod archive;
use crate::modules::Module;

pub(crate) const MODULE: Module = Module::new("bridge.whatsapp");

mod receive;
mod response;
pub(crate) use response::{admitted_binding, reply_to_admitted};
mod verification;
pub(crate) use verification::{global_webhook, service_webhook};
use galaris_bridge_whatsapp::identity;
