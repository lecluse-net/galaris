//! Confirm catalogue references against their source, without fetching bytes.

use futures_util::{StreamExt, stream};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, PgConnection, PgPool};
use std::{collections::{BTreeMap, BTreeSet}, sync::LazyLock};
use uuid::Uuid;

use super::{catalogue_entries_sql, console_browser::uri};
use crate::{
    app::console::{ConsoleFiles, ConsoleReadError, FileError},
    core::crypto::Encryption,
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

#[derive(FromRow)]
pub(crate) struct CatalogueLocation {
    pub location_id: Uuid,
    pub binding_stamp: String,
    pub source_version: Option<String>,
    pub file_sha256: Option<String>,
    #[sqlx(flatten)]
    pub entry: CatalogueEntry,
    pub descriptor: serde_json::Value,
}

/// Select the live locations of one authorized item in the caller's
/// snapshot. Remote accounts have been verified outside this transaction.
pub(crate) async fn catalogue_locations(
    db: &mut PgConnection,
    agent: i32,
    id: Uuid,
    mail: bool,
    archives: serde_json::Value,
) -> Result<Vec<CatalogueLocation>, sqlx::Error> {
    static FILES: LazyLock<String> = LazyLock::new(|| format!(
        "WITH args AS (SELECT $2::uuid AS item,$3::integer,$4::integer,$7::jsonb)
         SELECT current_entry.*,e.descriptor,e.id AS location_id,e.source_version,e.file_sha256
         FROM ({}) current_entry JOIN public.file_catalog_entries e ON e.id=current_entry.id
         CROSS JOIN args WHERE current_entry.node_id=args.item ORDER BY current_entry.id",
        crate::app::file_share::providers::messenger::with_archive_accounts(catalogue_entries_sql(), "$7::jsonb")
    ));
    sqlx::query_as(FILES.as_str())
        .bind(agent)
        .bind(id)
        .bind(0_i32)
        .bind(0_i32)
        .bind(mail)
        .bind(vec![id])
        .bind(archives)
        .fetch_all(db)
        .await
}

pub(crate) async fn catalogue_archives(
    db: &mut PgConnection,
    agent: i32,
    id: Uuid,
    mail: bool,
    remote: &[i32],
) -> Result<Vec<(i32, i32, String)>, sqlx::Error> {
    if remote.is_empty() {
        return Ok(Vec::new());
    }
    static TARGETS: LazyLock<String> = LazyLock::new(|| format!(
        "WITH args AS (SELECT $4::integer)
         SELECT DISTINCT c.id,c.service_id,s.messenger_config->>'service'
         FROM ({}) e JOIN public.connections c ON c.id=e.connection_id
         JOIN public.services s ON s.id=c.service_id
         WHERE e.node_id=$2 AND e.journal AND c.id=ANY($3::integer[])",
        catalogue_entries_sql()
    ));
    sqlx::query_as(TARGETS.as_str())
        .bind(agent)
        .bind(id)
        .bind(remote)
        .bind(0_i32)
        .bind(mail)
        .bind(None::<Vec<Uuid>>)
        .fetch_all(db)
        .await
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
    verified: &[crate::app::file_share::providers::messenger::VerifiedArchive],
) -> Result<Vec<CatalogueEntry>, CatalogueProbeError> {
    let mut db = pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .await?;
    let archives = crate::app::file_share::providers::messenger::archived_accounts(&mut db, agent, encryption, verified).await?;
    // The shared catalogue relation uses $5 because Browse also binds its
    // criteria, offset and limit. Keep the same relation for rebinding here.
    static PROOFS: LazyLock<String> = LazyLock::new(|| format!(
        "WITH inputs AS (SELECT $2::uuid[] AS ids, $3::integer, $4::integer)
         SELECT observed.* FROM ({}) observed CROSS JOIN inputs
         WHERE observed.id = ANY(inputs.ids)",
        crate::app::file_share::providers::messenger::with_archive_accounts(catalogue_entries_sql(), "$7::jsonb"),
    ));
    let ids: Vec<_> = candidates.iter().map(|candidate| candidate.id).collect();
    let live: BTreeMap<_, _> = sqlx::query_as::<_, CatalogueEntry>(PROOFS.as_str())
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
    let requested = current.iter().filter(|entry| entry.connected)
        .map(|entry| (entry.connection_id, entry.service_code.as_str())).collect();
    let providers = super::connected::accounts(&mut db, agent, requested, encryption).await?;
    let mut inbox = BTreeMap::new();
    if mail && let Some(key) = encryption {
        let mut parts = BTreeMap::new();
        for entry in current.iter().copied().filter(|e| !e.mail_proof.is_empty()) {
            parts.entry((entry.connection_id, entry.uri.clone()))
                .or_insert_with(Vec::new).push(entry);
        }
        let messages: Vec<_> = parts.keys().map(|(id, uri)| (*id, uri.as_str())).collect();
        let probes = crate::app::file_share::providers::mail::indexed::prepare_many(&mut db, agent, &messages, key).await?;
        for ((id, uri), check) in probes {
            let Some(entries) = parts.remove(&(id, uri)) else { continue };
            // Every MIME part passed its own retained-content check. Fan out
            // the one live message proof to all references to that part.
            inbox.entry((id, entries[0].mail_proof.clone()))
                .or_insert_with(|| (check, Vec::new()))
                .1
                .extend(entries.into_iter().cloned());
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
            if let Some(client) = providers.get(&entry.connection_id)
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
