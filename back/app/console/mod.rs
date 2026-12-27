use crate::modules::Module;

mod accounts;
pub(crate) use accounts::account_binding;
mod bound;
#[cfg(test)]
pub(crate) use bound::fixture;
mod credentials;
mod deployment;
pub(crate) use deployment::update_editors;
mod files;
mod keys;
mod legacy;
mod manager;
pub(crate) use manager::embedded_enabled;
mod models;
mod native;
mod privileges;
mod provision;
pub(crate) use provision::initialize_console;
mod router;
mod sftp;
mod transport;

pub(crate) use bound::{
    BoundConsole, CheckoutObservation, CommandPlan, CommandRequest, ConsoleError, EditorEndpoint,
    EditorStream, Probe, RepositoryListing, RepositoryTarget, SelectedConsole,
};
pub(crate) use files::{ConsoleFiles, FileEntry, FileError};
pub(crate) use router::{routes, test_saved_connection};
pub(crate) use sftp::ReadError as ConsoleReadError;

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    ..Module::new("app.console")
};
