//! Evidence for a user attaching a previously written Console file.
use sqlx::{Postgres, Transaction};
use subtle::ConstantTimeEq;

use super::console_browser::uri;
use crate::{
    app::console::{ConsoleFiles, ConsoleReadError, FileError},
    core::params::crypto::Encryption,
};

#[derive(Debug)]
pub(crate) enum Error {
    Database(sqlx::Error),
    Unavailable,
}

impl From<sqlx::Error> for Error {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}

fn locator(reference: &str) -> Option<String> {
    let path = uri::path(reference)?;
    (path != "." && uri::resource(&path, false) == reference).then_some(path)
}

/// Retain the agent's live Console binding through proof and receipt commit.
/// This validates bytes without exposing them to the operator or storing a copy.
pub(crate) async fn prove_in(
    tx: &mut Transaction<'_, Postgres>,
    encryption: Option<&Encryption>,
    agent: i32,
    reference: &str,
    size: u64,
    digest: [u8; 32],
) -> Result<bool, Error> {
    let Some(path) = locator(reference) else {
        return Ok(false);
    };
    let Some((_, files, _)) =
        ConsoleFiles::open_for_agent(&mut *tx, agent, encryption, true).await?
    else {
        return Err(Error::Unavailable);
    };
    prove(&files, path, size, digest).await
}

async fn prove(
    files: &ConsoleFiles,
    path: String,
    size: u64,
    digest: [u8; 32],
) -> Result<bool, Error> {
    match files.file_info(path.clone(), true, size).await {
        Ok(entry) => Ok(!entry.is_dir
            && entry.path == path
            && entry.size == size
            && bool::from(
                entry
                    .sha256
                    .as_bytes()
                    .ct_eq(hex::encode(digest).as_bytes()),
            )),
        Err(
            FileError::Missing
            | FileError::WrongKind
            | FileError::Ssh(
                ConsoleReadError::UnsafePath
                | ConsoleReadError::InvalidLocator
                | ConsoleReadError::TooLarge
                | ConsoleReadError::Changed,
            ),
        ) => Ok(false),
        Err(_) => Err(Error::Unavailable),
    }
}

#[cfg(test)]
#[path = "tests/console_proof/mod.rs"]
mod tests;
