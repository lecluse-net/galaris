use crate::modules::Module;

mod client;
mod configuration;
mod engine;

pub(crate) use configuration::{discover_definitions, load_configuration, routes};
pub(crate) use engine::{CANCEL_MODE, Engine, RunReference, RunStatus, SERVICE_CODE, WebhookFile};

#[cfg(test)]
mod tests;

pub(crate) const MODULE: Module = Module::new("bridge.n8n");
