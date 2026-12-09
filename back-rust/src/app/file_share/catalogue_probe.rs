//! Confirm catalogue references against their source, without fetching bytes.

use serde::{Deserialize, Serialize};
use sqlx::{PgPool, FromRow};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

use super::{catalogue_entries_sql, console_browser::uri};
use crate::{
    app::console::{ConsoleFiles, ConsoleReadError, FileError},
    core::params::crypto::Encryption,
};

#[derive(Clone, Debug, Deserialize, Serialize, FromRow, Eq, PartialEq)]
pub(crate) struct CatalogueEntry {
    id: Uuid,
    node_id: Uuid,
    connection_id: i32,
    binding_stamp: String,
    uri: String,
    runtime: String,
    generation: i32,
    service_code: String,
    indexing_mode: String,
}

#[derive(Debug)]
pub(crate) enum CatalogueProbeError {
    Database(sqlx::Error),
    Unsupported,
    Unavailable,
}

impl From<sqlx::Error> for CatalogueProbeError {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}

const BATCH_SIZE: usize = 500;

/// Rebind before selecting credentials and share one pinned account within
/// the page. Return only eligible entries whose metadata actually exists.
/// The consumer admits each entry against a fresh SQL snapshot after I/O.
pub(crate) async fn probe_catalogue(
    pool: &PgPool,
    encryption: Option<&Encryption>,
    agent: i32,
    mail: bool,
    candidates: &[CatalogueEntry],
) -> Result<Vec<CatalogueEntry>, CatalogueProbeError> {
    let mut db = pool.begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY").await?;
    // The shared catalogue relation uses $5 because Browse also binds its
    // criteria, offset and limit. Keep the same relation for rebinding here.
    let query = format!(
        "WITH inputs AS (SELECT $2::uuid[] AS ids, $3::integer, $4::integer)
         SELECT observed.* FROM ({}) observed CROSS JOIN inputs
         WHERE observed.id = ANY(inputs.ids)",
        catalogue_entries_sql(),
    );
    let ids: Vec<_> = candidates.iter().map(|candidate| candidate.id).collect();
    let live: BTreeMap<_, _> = sqlx::query_as::<_, CatalogueEntry>(&query)
        .bind(agent)
        .bind(ids)
        .bind(0_i32)
        .bind(0_i32)
        .bind(mail)
        .fetch_all(&mut *db)
        .await?
        .into_iter()
        .map(|entry| (entry.id, entry))
        .collect();
    let current: Vec<_> = candidates.iter().filter(|entry| live.get(&entry.id) == Some(*entry)).collect();
    let needs_console = current.iter().any(|entry|
        entry.service_code == "console" && entry.indexing_mode == "known_uris");
    let console = if needs_console {
        ConsoleFiles::open_for_agent(&mut db, agent, encryption, false).await?
    } else {
        None
    };
    db.commit().await?;

    let mut paths: BTreeMap<String, Vec<&CatalogueEntry>> = BTreeMap::new();
    let mut unsupported = BTreeSet::new();
    let mut unavailable = BTreeSet::new();
    for entry in current {
        if entry.service_code != "console" {
            unsupported.insert(entry.node_id);
            continue;
        }
        if entry.indexing_mode != "known_uris" {
            continue;
        }
        let Some((connection, _, _)) = &console else {
            unavailable.insert(entry.node_id);
            continue;
        };
        if entry.connection_id != *connection {
            continue;
        }
        let Some(path) = uri::path(&entry.uri) else {
            continue;
        };
        if uri::resource(&path, entry.uri.ends_with('/')) == entry.uri {
            paths.entry(path).or_default().push(entry);
        }
    }
    let mut confirmed = Vec::new();
    if let Some((_, files, _)) = console {
        let requests: Vec<_> = paths.keys().cloned().collect();
        for batch in requests.chunks(BATCH_SIZE) {
            let results = match files.catalogue_file_infos(batch.to_vec()).await {
                Ok(results) => results,
                Err(_) => {
                    for entries in batch.iter().filter_map(|path| paths.get(path)) {
                        unavailable.extend(entries.iter().map(|entry| entry.node_id));
                    }
                    continue;
                }
            };
            for (path, result) in batch.iter().zip(results) {
                let entries = &paths[path];
                match result {
                    Ok(info) => confirmed.extend(entries.iter().filter(|entry|
                        uri::resource(&info.path, info.is_dir) == entry.uri).map(|entry| (*entry).clone())),
                    Err(FileError::Missing | FileError::WrongKind | FileError::Ssh(
                        ConsoleReadError::UnsafePath | ConsoleReadError::InvalidLocator,
                    )) => {}
                    Err(_) => unavailable.extend(entries.iter().map(|entry| entry.node_id)),
                }
            }
        }
    }
    for entry in &confirmed {
        unavailable.remove(&entry.node_id);
        unsupported.remove(&entry.node_id);
    }
    if !unavailable.is_empty() {
        return Err(CatalogueProbeError::Unavailable);
    }
    if !unsupported.is_empty() {
        return Err(CatalogueProbeError::Unsupported);
    }
    Ok(confirmed)
}
