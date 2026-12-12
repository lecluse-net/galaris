use crate::modules::Module;

mod client;
mod configuration;
mod engine;

pub(crate) use client::Error;
pub(crate) use configuration::{
    API_SETTINGS, EXECUTION_LOOKUP, LAUNCH_SETTINGS, discover_definitions, load_configuration,
    prepare_discovery, prepare_launch, routes,
};
pub(crate) use engine::{
    CANCEL_MODE, Engine, PreparedStart, RunReference, RunStatus, SERVICE_CODE, Snapshot, StartReceipt, WebhookFile,
};

#[cfg(test)]
mod tests;

/// Integration tests temporarily point the shared disposable database at
/// their own local provider. Keep these fixtures isolated from one another.
#[cfg(test)]
pub(crate) static TEST_SETTINGS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub(crate) const MODULE: Module = Module::new("bridge.n8n");
