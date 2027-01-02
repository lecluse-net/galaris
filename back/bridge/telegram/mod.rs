use crate::modules::Module;

#[cfg(not(any(test, galaris_coverage)))]
pub(crate) use galaris_bridge_telegram::{inbound, outbound, polling};
#[cfg(any(test, galaris_coverage))]
use galaris_bridge_telegram::identity;
#[cfg(any(test, galaris_coverage))]
pub(crate) mod inbound;
pub(crate) mod live;
pub(crate) use live::check_connection;
#[cfg(any(test, galaris_coverage))]
mod outbound;
#[cfg(any(test, galaris_coverage))]
pub(crate) mod polling;

pub(crate) const MODULE: Module = Module::new("bridge.telegram");
