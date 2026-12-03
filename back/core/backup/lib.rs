//! Offline creation and verification of the released Galaris v1 backup format.
//!
//! The installer may call this while the application is still serving. It
//! makes no change to PostgreSQL, the live data tree, or the input archive.

mod archive;
mod postgres;
mod restore;
mod restore_tree;
mod save;

pub use restore::restore;
pub use save::save;

use std::fmt::{self, Display};
use std::io::{self, Write};
use std::path::Path;

use archive::VerifiedBackup;
use postgres::Installation;

/// A safe operator diagnostic. Raw archive metadata and credentials are
/// never included, even if they appear in a parser or PostgreSQL error.
#[derive(Debug)]
pub struct Error {
    detail: String,
    location: &'static std::panic::Location<'static>,
}

impl Error {
    #[track_caller]
    fn new(detail: impl Into<String>) -> Self {
        Self { detail: detail.into(), location: std::panic::Location::caller() }
    }

    #[track_caller]
    fn io(stage: &'static str, cause: io::Error) -> Self {
        // Several tar parser errors interpolate the affected member name.
        // Keep only the OS error or structured I/O category in evidence.
        let errno = cause.raw_os_error().map_or_else(String::new, |code| format!(" (errno {code})"));
        Self::new(format!("{stage}: {}{errno}", cause.kind()))
    }
}

impl Display for Error {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "{}; location={}", self.detail, self.location)
    }
}

impl std::error::Error for Error {}

/// Verify an existing archive with the maintenance launcher's current
/// encryption key and the installed backend's PostgreSQL settings.
/// Successful client warnings are written redacted to `diagnostics`.
pub fn verify(path: &Path, diagnostics: &mut dyn Write) -> Result<(), Error> {
    let installation = Installation::read(Path::new("/installed-environment.json"))?;
    let workspace = archive::workspace_for(path)?;
    let result = verify_snapshot(path, workspace.path(), &installation, diagnostics).map(|_| ());
    // Secure temporary files contain the plaintext recovery secrets. Surface
    // a cleanup error without hiding the original verification failure.
    let cleanup = workspace.close().map_err(|error| Error::io("remove backup workspace", error));
    match (result, cleanup) {
        (Err(primary), Err(cleanup)) => {
            if writeln!(diagnostics, "Backup verification cleanup failed: {cleanup}").is_err() {
                return Err(Error::new(format!("{primary}; verification cleanup failed and its diagnostic could not be written: {cleanup}")));
            }
            Err(primary)
        }
        (Err(primary), Ok(())) => Err(primary),
        (Ok(()), cleanup) => cleanup,
    }
}

fn verify_snapshot<'a>(
    path: &Path, workspace: &'a Path, installation: &Installation, diagnostics: &mut dyn Write,
) -> Result<VerifiedBackup<'a>, Error> {
    let backup = VerifiedBackup::open(path, workspace, installation.encryption_key())?;
    if backup.postgres_major() != installation.server_major(&backup, diagnostics)? {
        return Err(Error::new("Restoration requires the same PostgreSQL major version"));
    }
    installation.verify_dump(&backup, diagnostics)?;
    restore_tree::stage(&backup, &workspace.join("data"))?;
    Ok(backup)
}
