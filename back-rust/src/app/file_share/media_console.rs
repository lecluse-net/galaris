//! Live checksum observations for stored analyses of Console files.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use sqlx::{FromRow, PgPool};

use super::console_browser::uri;
use crate::{
    app::console::{ConsoleFiles, ConsoleReadError, FileError},
    core::params::crypto::Encryption,
};

/// An embeddable relation for the selected Agent (`$1`). A binding represents
/// one uniquely active Console and contains no credentials.
pub(crate) fn console_media_binding_sql() -> &'static str {
    include_str!("media_console_binding.sql")
}

#[derive(Clone, Debug, Deserialize, Eq, FromRow, PartialEq, Serialize)]
pub(crate) struct ConsoleMediaBinding {
    pub(crate) connection_id: i32,
    pub(crate) stamp: String,
}

#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct ConsoleMediaCheck {
    pub(crate) uri: String,
    pub(crate) binding: ConsoleMediaBinding,
}

#[derive(Debug, Serialize)]
pub(crate) struct ConsoleMediaObservation {
    pub(crate) uri: String,
    pub(crate) binding: ConsoleMediaBinding,
    pub(crate) decision: i16,
    pub(crate) digest: Option<String>,
}

fn media_path(reference: &str) -> Option<String> {
    let path = uri::path(reference)?;
    (path != "." && uri::resource(&path, false) == reference).then_some(path)
}

fn result_fields(result: Result<&String, &FileError>) -> (i16, Option<String>) {
    match result {
        Ok(digest) => (1, Some(digest.clone())),
        Err(
            FileError::Missing
            | FileError::PermissionDenied
            | FileError::WrongKind
            | FileError::Ssh(
                ConsoleReadError::Changed
                | ConsoleReadError::InvalidLocator
                | ConsoleReadError::InvalidText
                | ConsoleReadError::UnsafePath,
            ),
        ) => (0, None),
        Err(_) => (3, None),
    }
}

/// Rebind before choosing credentials, then release the snapshot before SSH.
/// The caller may use an observation only under that same binding in a fresh
/// snapshot. No result or transport error can witness an earlier binding.
pub(crate) async fn probe_console_media(
    pool: &PgPool,
    encryption: Option<&Encryption>,
    agent: i32,
    checks: &[ConsoleMediaCheck],
) -> Result<Vec<ConsoleMediaObservation>, sqlx::Error> {
    if checks.is_empty() {
        return Ok(Vec::new());
    }
    let mut db = pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .await?;
    let binding = sqlx::query_as::<_, ConsoleMediaBinding>(console_media_binding_sql())
        .bind(agent)
        .fetch_optional(&mut *db)
        .await?;
    let Some(binding) = binding else {
        db.commit().await?;
        return Ok(Vec::new());
    };
    let targets: BTreeMap<_, _> = checks
        .iter()
        .filter(|check| check.binding == binding)
        .map(|check| (check.uri.as_str(), media_path(&check.uri)))
        .collect();
    let paths: Vec<_> = targets
        .values()
        .flatten()
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let files = if paths.is_empty() {
        None
    } else {
        ConsoleFiles::open_for_agent(&mut db, agent, encryption, false)
            .await?
            .filter(|(id, _, _)| *id == binding.connection_id)
    };
    db.commit().await?;

    let results: BTreeMap<_, _> = match files {
        Some((_, files, _)) => match files.media_file_checksums(paths.clone()).await {
            Ok(results) => paths.into_iter().zip(results).collect(),
            Err(_) => BTreeMap::new(),
        },
        None => BTreeMap::new(),
    };
    Ok(targets
        .into_iter()
        .map(|(uri, path)| {
            let (decision, digest) = match path {
                None => (0, None),
                Some(path) => results
                    .get(&path)
                    .map_or((3, None), |result| result_fields(result.as_ref())),
            };
            ConsoleMediaObservation {
                uri: uri.to_owned(),
                binding: binding.clone(),
                decision,
                digest,
            }
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn console_media_checks_normalized_locators_without_query_or_root() {
        assert_eq!(
            media_path("console://~/audio%20%C3%A9.wav").as_deref(),
            Some("~/audio é.wav")
        );
        for invalid in [
            "console://",
            "console://audio/",
            "console://../other/audio.wav",
            "console://audio.wav?token=synthetic",
            "https://example.invalid/audio.wav",
        ] {
            assert!(media_path(invalid).is_none());
        }
    }

    #[test]
    fn media_proof_distinguishes_denial_from_transport_failure() {
        assert_eq!(result_fields(Err(&FileError::PermissionDenied)), (0, None));
        assert_eq!(
            result_fields(Err(&FileError::Ssh(ConsoleReadError::Timeout))),
            (3, None)
        );
        assert_eq!(
            result_fields(Err(&FileError::Ssh(ConsoleReadError::TooLarge))),
            (3, None)
        );
    }
}
