use crate::modules::Module;

mod bound;
mod deployment;
mod files;
mod keys;
mod legacy;
mod manager;
mod models;
mod native;
mod privileges;
mod provision;
mod router;
mod sftp;
mod transport;

pub(crate) use bound::{
    BoundConsole, CheckoutObservation, ConsoleError, RecoveredRun, RepositoryListing,
    RepositoryTarget, TerminalState,
};
pub(crate) use files::{ConsoleFiles, FileEntry, FileError};
pub(crate) use router::routes;
pub(crate) use sftp::ReadError as ConsoleReadError;

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    ..Module::new("app.console")
};
