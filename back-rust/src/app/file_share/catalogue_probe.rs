//! Confirm catalogue references against their source, without fetching bytes.

use futures_util::{StreamExt, stream};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, PgPool};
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
    journal: bool,
    connected: bool,
    mail_proof: String,
}

#[derive(Debug)]
pub(crate) enum CatalogueProbeError {
    Database(sqlx::Error),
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
    verified: &[crate::app::messenger::VerifiedArchive],
) -> Result<Vec<CatalogueEntry>, CatalogueProbeError> {
    let mut db = pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .await?;
    let archives = crate::app::messenger::archived_accounts(&mut db, agent, encryption, verified).await?;
    // The shared catalogue relation uses $5 because Browse also binds its
    // criteria, offset and limit. Keep the same relation for rebinding here.
    let query = format!(
        "WITH inputs AS (SELECT $2::uuid[] AS ids, $3::integer, $4::integer)
         SELECT observed.* FROM ({}) observed CROSS JOIN inputs
         WHERE observed.id = ANY(inputs.ids)",
        crate::app::messenger::with_archive_accounts(catalogue_entries_sql(), "$7::jsonb"),
    );
    let ids: Vec<_> = candidates.iter().map(|candidate| candidate.id).collect();
    let live: BTreeMap<_, _> = sqlx::query_as::<_, CatalogueEntry>(&query)
        .bind(agent)
        .bind(ids)
        .bind(0_i32)
        .bind(0_i32)
        .bind(mail)
        .bind(
            candidates
                .iter()
                .map(|candidate| candidate.node_id)
                .collect::<Vec<_>>(),
        )
        .bind(serde_json::json!(archives))
        .fetch_all(&mut *db)
        .await?
        .into_iter()
        .map(|entry| (entry.id, entry))
        .collect();
    let current: Vec<_> = candidates
        .iter()
        .filter(|entry| live.get(&entry.id) == Some(*entry))
        .collect();
    let needs_console = current
        .iter()
        .any(|entry| entry.service_code == "console" && entry.indexing_mode == "known_uris");
    let console = if needs_console {
        ConsoleFiles::open_for_agent(&mut db, agent, encryption, false).await?
    } else {
        None
    };
    let mut providers = BTreeMap::new();
    for entry in current.iter().filter(|e| e.connected) {
        if let std::collections::btree_map::Entry::Vacant(slot) = providers.entry(entry.connection_id) {
            slot.insert(
                super::connected::account(
                    &mut db,
                    agent,
                    entry.connection_id,
                    &entry.service_code,
                    encryption,
                )
                .await?
                .map(std::sync::Arc::new),
            );
        }
    }
    let mut inbox = BTreeMap::new();
    if mail && let Some(key) = encryption {
        for entry in current.iter().copied().filter(|e| !e.mail_proof.is_empty()) {
            if let Some(check) =
                crate::bridge::mail::indexed::prepare(&mut db, agent, entry.connection_id, &entry.uri, key)
                    .await?
            {
                // Every MIME part passed its own retained-content check.
                // One IMAP lookup proves message existence for all of them.
                inbox
                    .entry((entry.connection_id, entry.mail_proof.clone()))
                    .or_insert_with(|| (check, Vec::new()))
                    .1
                    .push(entry.clone());
            }
        }
    }
    db.commit().await?;

    let mut paths: BTreeMap<String, Vec<&CatalogueEntry>> = BTreeMap::new();
    let mut unavailable = BTreeSet::new();
    let mut confirmed = Vec::new();
    let mut remote = Vec::new();
    for entry in current {
        if entry.journal {
            confirmed.push(entry.clone());
            continue;
        }
        if entry.connected {
            if let Some(Some(client)) = providers.get(&entry.connection_id)
                && let Some((_, path)) = entry.uri.split_once("://")
            {
                remote.push((entry.clone(), client.clone(), path.to_owned()));
            }
            continue;
        }
        // A live binding alone is insufficient without a trusted descriptor.
        // Keep independently confirmed locations of the same node.
        if entry.service_code != "console" {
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
    let mut checks = stream::iter(remote)
        .map(|(entry, client, path)| async move { client.readable(&path).await.map(|()| entry) })
        .buffer_unordered(4);
    while let Some(observation) = checks.next().await {
        confirmed.extend(observation);
    }
    let mut receipts = stream::iter(inbox.into_values())
        .map(|(check, entries)| async move { check.readable().await.then_some(entries) })
        .buffer_unordered(4);
    while let Some(observation) = receipts.next().await {
        if let Some(observation) = observation {
            confirmed.extend(observation);
        }
    }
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
                    Ok(info) => confirmed.extend(
                        entries
                            .iter()
                            .filter(|entry| uri::resource(&info.path, info.is_dir) == entry.uri)
                            .map(|entry| (*entry).clone()),
                    ),
                    Err(
                        FileError::Missing
                        | FileError::WrongKind
                        | FileError::Ssh(ConsoleReadError::UnsafePath | ConsoleReadError::InvalidLocator),
                    ) => {}
                    Err(_) => unavailable.extend(entries.iter().map(|entry| entry.node_id)),
                }
            }
        }
    }
    for entry in &confirmed {
        unavailable.remove(&entry.node_id);
    }
    if !unavailable.is_empty() {
        return Err(CatalogueProbeError::Unavailable);
    }
    Ok(confirmed)
}
