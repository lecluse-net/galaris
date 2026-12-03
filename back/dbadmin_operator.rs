//! Shared database entry point for development synchronization and startup.

use std::ffi::OsString;
use std::io::Write;
use galaris_dbadmin::synchronize::{self, OperationMode};

pub(crate) const SUBCOMMAND: &str = "dbadmin-synchronize";

pub(crate) fn run(args: &[OsString], output: &mut impl Write) -> Result<(), String> {
    let mode = match args {
        [] => OperationMode::from_environment(),
        [flag, mode] if flag == "--mode" && mode == "development" => OperationMode::Development,
        [flag, mode] if flag == "--mode" && mode == "production" => OperationMode::Production,
        _ => return Err(format!("usage: galaris-runtime {SUBCOMMAND} [--mode development|production]")),
    };
    let actions = crate::standalone_action_catalogue()?;
    let data = crate::standalone_data_catalogue()?;
    // The coordinator rejects any missing release owner before connecting.
    // Both development sync and startup must have exactly the same writer.
    synchronize::run_from_environment(&actions, &data, mode, output)
}
