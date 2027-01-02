use crate::modules::Module;

mod accounts;
pub(crate) use accounts::{ReleaseTarget, account_binding, release_targets};
mod bound;
#[cfg(test)]
pub(crate) use bound::fixture;
mod credentials;
mod deployment;
pub(crate) use deployment::{
    Access, ActiveRelease, Attachment, Inspection, LegacyRelease, Progress, ReleasePayload, ReleaseSessions, StagedRelease, install_as,
};
pub(crate) use transport::helper_version;
#[cfg(test)]
#[path = "tests/support/authorization.rs"]
mod authorization;
#[cfg(test)]
pub(crate) use authorization::check_release_authorization;
mod files;
mod keys;
use galaris_app_console::manager;
pub(crate) use manager::embedded_enabled;
mod models;
mod native;
mod privileges;
mod provision;
pub(crate) use provision::subscribe_to_agents;
mod router;
mod sftp;
mod transport;
pub(crate) use galaris_app_console::uri;

pub(crate) use bound::{
    BoundConsole, CheckoutObservation, CommandError, CommandPlan, CommandRequest, ConsoleError,
    Probe, RepositoryListing, RepositoryTarget, SelectedConsole,
};
pub(crate) use files::{ConsoleFiles, FileEntry, FileError};
pub(crate) use router::{routes, test_saved_connection};
pub(crate) use sftp::ReadError as ConsoleReadError;

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    ..Module::new("app.console")
};

// Transport operations for adapters using a resolved Console account.
pub(crate) mod ssh {
    pub(crate) use super::native::{Installation, release_error};
    pub(crate) use super::deployment::{home_uid, checked_file, directory_exists};
    pub(crate) use super::sftp::{
        ConsoleCredentials, Deadline, ReadError, home, missing,
        read_exact_text, set_timeout, transport_error, with_session,
    };
}

pub(crate) mod tools;
pub(crate) const TOOL_INVENTORY: &str = include_str!("tools.json");
