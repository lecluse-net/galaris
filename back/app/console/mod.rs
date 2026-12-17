use crate::modules::Module;

mod bound;
#[cfg(test)]
pub(crate) use bound::fixture;
mod deployment;
pub(crate) use deployment::update_editors;
mod files;
mod keys;
mod legacy;
mod manager;
mod models;
mod native;
mod privileges;
mod provision;
pub(crate) use provision::initialize_console;
mod router;
mod sftp;
mod transport;

pub(crate) use bound::{
    Probe,
    BoundConsole, CheckoutObservation, CommandPlan, CommandRequest, ConsoleError, EditorEndpoint, EditorStream,
    RecoveredRun, RepositoryListing,
    RepositoryTarget, TerminalState,
};
pub(crate) use files::{ConsoleFiles, FileEntry, FileError};
pub(crate) use router::{routes, test_saved_connection};
pub(crate) use sftp::ReadError as ConsoleReadError;

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    ..Module::new("app.console")
};
