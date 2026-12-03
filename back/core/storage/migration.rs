//! Resumable transfer of domain-declared attachments into the managed disk registry.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use galaris_database::{Postgres, Row, Settings, Transaction, query, query_scalar};
use serde::{Deserialize, Serialize};

use crate::{dbadmin, disk::canonical_uuid, migration_disk as fs};

const MANIFEST: &str = "internal-files.json";
const MANIFEST_DIRECTORY: &[&str] = &[".migration"];

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind { Chat, Document }

/// No paths or credentials cross this boundary, only identities and aliases
/// from the owning domain's locked database inventory.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LegacyFile {
    pub kind: Kind,
    pub uuid: String,
    pub name: String,
    pub media_type: String,
    pub aliases: BTreeSet<String>,
}

#[derive(PartialEq, Eq, Serialize, Deserialize)]
struct Entry {
    #[serde(flatten)]
    file: LegacyFile,
    #[serde(flatten)]
    fingerprint: fs::Fingerprint,
}

#[derive(PartialEq, Eq, Serialize, Deserialize)]
struct Manifest {
    version: u8,
    files: BTreeMap<String, Entry>,
}

pub struct Roots<'a> {
    pub managed: &'a Path,
    pub chat: &'a Path,
    pub document: &'a Path,
}

#[derive(Clone, Copy)]
pub enum Operation { Transfer, Retire }

struct Mounted {
    managed: File,
    chat: Option<File>,
    document: Option<File>,
}

impl Mounted {
    async fn bind(tx: &mut Transaction<'_, Postgres>, database: &Settings, roots: Roots<'_>) -> Result<Self, String> {
        let binding = dbadmin::ensure_disk_in(tx, database, roots.managed).await?;
        let managed = fs::root(roots.managed).map_err(|error| io_failure("open managed store", error))?;
        let mut marker = String::new();
        fs::regular(&managed, ".store-uuid").and_then(|file| file.take(129).read_to_string(&mut marker))
            .map_err(|error| io_failure("read managed volume identity", error))?;
        if marker.len() > 128 || marker.trim() != binding {
            return Err("Managed file volume missing or replaced; restore its original mount".into());
        }
        let chat = fs::optional(fs::root(roots.chat)).map_err(|error| io_failure("open legacy Chat store", error))?;
        let document = fs::optional(fs::root(roots.document)).map_err(|error| io_failure("open legacy document store", error))?;
        Ok(Self { managed, chat, document })
    }

    fn source(&self, file: &LegacyFile) -> io::Result<Option<(File, String)>> {
        let (root, ancestors, name) = match file.kind {
            Kind::Chat => (self.chat.as_ref(), vec!["attachments", &file.uuid[..2]], file.uuid.replace('-', "")),
            Kind::Document => (self.document.as_ref(), vec![&file.uuid[..2]], file.uuid.clone()),
        };
        let Some(root) = root else { return Ok(None) };
        Ok(fs::descendant(root, &ancestors, false)?.map(|directory| (directory, name)))
    }

    fn source_file(&self, file: &LegacyFile) -> io::Result<Option<File>> {
        match self.source(file)? {
            Some((directory, name)) => fs::optional(fs::regular(&directory, &name)),
            None => Ok(None),
        }
    }

    fn destination_file(&self, file: &LegacyFile) -> io::Result<Option<File>> {
        match fs::descendant(&self.managed, &file.shards(), false)? {
            Some(directory) => fs::optional(fs::regular(&directory, &file.uuid)),
            None => Ok(None),
        }
    }

    fn read_manifest(&self) -> Result<Option<Manifest>, String> {
        let read = (|| {
            let Some(directory) = fs::descendant(&self.managed, MANIFEST_DIRECTORY, false)? else { return Ok(None) };
            let Some(file) = fs::optional(fs::regular(&directory, MANIFEST))? else { return Ok(None) };
            let raw: serde_json::Value = serde_json::from_reader(io::BufReader::new(file))
                .map_err(|_| io::Error::other("Invalid file migration manifest"))?;
            let data: Manifest = serde_json::from_value(raw.clone())
                .map_err(|_| io::Error::other("Invalid file migration manifest"))?;
            // Strictly preserve the legacy inventory, including alias order and
            // metadata shape. A typed decode alone could discard extra keys or
            // collapse duplicated aliases in a modified manifest.
            if serde_json::to_value(&data).ok().as_ref() != Some(&raw) {
                return Err(io::Error::other("Invalid file migration manifest"));
            }
            if data.version != 1 { return Err(io::Error::other("Unknown file migration manifest version")) }
            Ok(Some(data))
        })();
        read.map_err(|error| io_failure("read internal file migration manifest", error))
    }

    fn inventory(&self, sources: Vec<LegacyFile>) -> Result<(Manifest, bool), String> {
        let previous = self.read_manifest()?;
        let mut files = BTreeMap::new();
        for file in sources {
            if !canonical_uuid(&file.uuid) || file.aliases.is_empty() {
                return Err("Invalid internal file migration inventory".into());
            }
            let key = file.key();
            let old = previous.as_ref().and_then(|manifest| manifest.files.get(&key));
            let source = self.source_file(&file).map_err(|error| io_failure("open legacy attachment", error))?;
            let incoming = match source {
                Some(input) => input,
                None if old.is_some() => self.destination_file(&file)
                    .map_err(|error| io_failure("open published attachment", error))?
                    .ok_or("A frozen internal attachment is missing from both file stores")?,
                None => return Err("A referenced internal attachment is missing; migration stopped".into()),
            };
            let max_size = old.map_or(i64::MAX as u64, |entry| entry.fingerprint.size);
            let fingerprint = fs::fingerprint(incoming, max_size).map_err(|error| io_failure("fingerprint internal attachment", error))?;
            if fingerprint.size > i64::MAX as u64 || old.is_some_and(|entry| entry.fingerprint != fingerprint) {
                return Err("Legacy file differs from the durable migration manifest".into());
            }
            if files.insert(key, Entry { file, fingerprint }).is_some() {
                return Err("Duplicate internal file migration identity".into());
            }
        }
        let mut identities = BTreeMap::new();
        for entry in files.values() {
            if identities.insert(&entry.file.uuid, &entry.fingerprint).is_some_and(|prior| prior != &entry.fingerprint) {
                return Err("Legacy UUID collision; no source has been removed".into());
            }
        }
        let inventory = Manifest { version: 1, files };
        if previous.as_ref().is_some_and(|frozen| frozen != &inventory) {
            return Err("Legacy file inventory changed; stop writers before retrying".into());
        }
        Ok((inventory, previous.is_some()))
    }

    fn persist(&self, inventory: &Manifest) -> Result<(), String> {
        let write = (|| {
            let directory = fs::descendant(&self.managed, MANIFEST_DIRECTORY, true)?
                .ok_or_else(|| io::Error::other("missing migration manifest directory"))?;
            fs::publish(&directory, MANIFEST, |file, _| fs::write_json(file, inventory))?;
            self.managed.sync_all()
        })();
        write.map_err(|error| io_failure("publish internal file migration manifest", error))?;
        if self.read_manifest()?.as_ref() != Some(inventory) {
            return Err("Legacy file inventory changed; stop writers before retrying".into());
        }
        Ok(())
    }

    fn publish(&self, entry: &Entry) -> Result<(), String> {
        let file = &entry.file;
        let expected = &entry.fingerprint;
        let publish = (|| {
            let shards = file.shards();
            let directory = fs::descendant(&self.managed, &shards, true)?
                .ok_or_else(|| io::Error::other("missing managed destination directory"))?;
            if fs::optional(fs::regular(&directory, &file.uuid))?.is_none() {
                fs::publish(&directory, &file.uuid, |output, temporary| {
                    let open_source = || self.source_file(file)?
                        .ok_or_else(|| io::Error::other("legacy source disappeared during transfer"));
                    fs::copy_verified(open_source()?, output, expected)?;
                    if &fs::fingerprint(fs::regular(&directory, temporary)?, expected.size)? != expected
                        || &fs::fingerprint(open_source()?, expected.size)? != expected
                    {
                        return Err(io::Error::other("legacy source changed during transfer"));
                    }
                    Ok(())
                })?;
            }
            let stored = fs::regular(&directory, &file.uuid)?;
            if &fs::fingerprint(stored.try_clone()?, expected.size)? != expected {
                return Err(io::Error::other("managed file destination conflicts with its manifest"));
            }
            stored.sync_all()?;
            fs::sync_ancestors(&self.managed, &shards)
        })();
        publish.map_err(|error| io_failure("publish legacy attachment", error))
    }

    fn retire(&self, entry: &Entry) -> Result<(), String> {
        let remove = (|| {
            let Some((directory, name)) = self.source(&entry.file)? else { return Ok(()) };
            if let Some(file) = fs::optional(fs::regular(&directory, &name))? {
                if fs::fingerprint(file, entry.fingerprint.size)? != entry.fingerprint {
                    return Err(io::Error::other("Legacy source changed before cleanup"));
                }
                // In addition to the complete preflight, confirm the destination
                // and source still match immediately before unlinking this source.
                let destination = self.destination_file(&entry.file)?
                    .ok_or_else(|| io::Error::other("Managed file disappeared before cleanup"))?;
                if fs::fingerprint(destination, entry.fingerprint.size)? != entry.fingerprint {
                    return Err(io::Error::other("Managed file failed integrity verification before cleanup"));
                }
                fs::unlink(&directory, &name)?;
            }
            // A prior interrupted unlink might not yet be durable.
            directory.sync_all()
        })();
        remove.map_err(|error| io_failure("retire verified legacy attachment", error))
    }

    fn sync_absent_sources(&self, inventory: &Manifest) -> Result<(), String> {
        for entry in inventory.files.values() {
            if let Some((directory, _)) = self.source(&entry.file)
                .map_err(|error| io_failure("open retired legacy source parent", error))?
            {
                directory.sync_all().map_err(|error| io_failure("sync retired legacy source parent", error))?;
            }
        }
        Ok(())
    }
}

impl LegacyFile {
    fn key(&self) -> String {
        let kind = match self.kind { Kind::Chat => "chat", Kind::Document => "document" };
        format!("{kind}:{}", self.uuid)
    }
    fn shards(&self) -> [&str; 2] { [&self.uuid[..2], &self.uuid[2..4]] }
    fn storage_key(&self) -> String { format!("{}/{}/{}", &self.uuid[..2], &self.uuid[2..4], self.uuid) }
}

/// Verify storage, aliases and bytes in the caller's action transaction.
pub async fn satisfied(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, roots: Roots<'_>,
    sources: Vec<LegacyFile>, operation: Operation,
) -> Result<bool, String> {
    let mounted = Mounted::bind(tx, database, roots).await?;
    let (inventory, frozen) = mounted.inventory(sources)?;
    if matches!(operation, Operation::Retire) {
        for entry in inventory.files.values() {
            if mounted.source_file(&entry.file).map_err(|error| io_failure("inspect legacy source", error))?.is_some() {
                return Ok(false);
            }
        }
    }
    let verified = verify(tx, database, &mounted, &inventory, frozen).await?;
    if verified && matches!(operation, Operation::Retire) {
        // A crash between the final unlink and its directory fsync leaves no
        // source to remove, but the next receipt must still confirm durability.
        mounted.sync_absent_sources(&inventory)?;
    }
    Ok(verified)
}

pub async fn apply(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, roots: Roots<'_>,
    sources: Vec<LegacyFile>, operation: Operation,
) -> Result<(), String> {
    let mounted = Mounted::bind(tx, database, roots).await?;
    let (inventory, frozen) = mounted.inventory(sources)?;
    match operation {
        Operation::Transfer => {
            if frozen {
                fs::sync_ancestors(&mounted.managed, MANIFEST_DIRECTORY)
                    .map_err(|error| io_failure("sync frozen migration manifest", error))?;
            } else {
                mounted.persist(&inventory)?;
            }
            for entry in inventory.files.values() {
                mounted.publish(entry)?;
                register(tx, database, entry).await?;
            }
        }
        Operation::Retire => {
            // This phase sees the already-committed transfer and never repairs
            // incomplete registry entries. Validate *all* files before unlink.
            if !verify(tx, database, &mounted, &inventory, frozen).await? {
                return Err("File migration registry is incomplete; all sources retained".into());
            }
            for entry in inventory.files.values() { mounted.retire(entry)?; }
        }
    }
    Ok(())
}

async fn verify(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, mounted: &Mounted,
    inventory: &Manifest, frozen: bool,
) -> Result<bool, String> {
    if !frozen && !inventory.files.is_empty() { return Ok(false); }
    for entry in inventory.files.values() {
        if !registered_file(tx, database, entry).await? { return Ok(false); }
        let destination = mounted.destination_file(&entry.file)
            .map_err(|error| io_failure("open managed attachment", error))?;
        let Some(destination) = destination else { return Ok(false) };
        if fs::fingerprint(destination, entry.fingerprint.size)
            .map_err(|error| io_failure("verify managed attachment", error))? != entry.fingerprint
        {
            return Err("Migrated file failed integrity verification".into());
        }
        for alias in &entry.file.aliases {
            if !registered_alias(tx, database, entry, alias).await? { return Ok(false); }
        }
    }
    Ok(true)
}

async fn registered_file(tx: &mut Transaction<'_, Postgres>, database: &Settings, entry: &Entry) -> Result<bool, String> {
    let matched = query_scalar::<_, bool>("SELECT backend = 'disk' AND storage_key = $2 AND size_bytes = $3
            AND sha256 = $4 AND deleted_at IS NULL AND purged_at IS NULL
         FROM public.files WHERE id = $1::text::uuid FOR SHARE")
        .bind(&entry.file.uuid).bind(entry.file.storage_key()).bind(entry.fingerprint.size as i64)
        .bind(&entry.fingerprint.sha256).fetch_optional(&mut **tx).await
        .map_err(|error| sql_failure(database, "verify managed file registration", &error))?;
    Ok(matched == Some(true))
}

async fn registered_alias(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, entry: &Entry, alias: &str,
) -> Result<bool, String> {
    let matched = query_scalar::<_, bool>(
        "SELECT file_id = $2::text::uuid FROM public.file_aliases WHERE uri = $1 FOR SHARE",
    ).bind(alias).bind(&entry.file.uuid).fetch_optional(&mut **tx).await
        .map_err(|error| sql_failure(database, "verify managed file alias", &error))?;
    Ok(matched == Some(true))
}

async fn register(tx: &mut Transaction<'_, Postgres>, database: &Settings, entry: &Entry) -> Result<(), String> {
    let file = &entry.file;
    query("INSERT INTO public.files (id, name, original_name, media_type, size_bytes, sha256, backend, storage_key)
           VALUES ($1::text::uuid, left($2, 512), left($2, 512), left($3, 255), $4, $5, 'disk', $6)
           ON CONFLICT (id) DO NOTHING")
        .bind(&file.uuid).bind(&file.name).bind(&file.media_type).bind(entry.fingerprint.size as i64)
        .bind(&entry.fingerprint.sha256).bind(file.storage_key()).execute(&mut **tx).await
        .map_err(|error| sql_failure(database, "register migrated file", &error))?;
    if !registered_file(tx, database, entry).await? {
        return Err("Managed file identity conflicts with existing bytes".into());
    }
    for alias in &file.aliases {
        query("INSERT INTO public.file_aliases (id, uri, file_id) VALUES (gen_random_uuid(), $1, $2::text::uuid)
               ON CONFLICT (uri) DO NOTHING")
            .bind(alias).bind(&file.uuid).execute(&mut **tx).await
            .map_err(|error| sql_failure(database, "register migrated file alias", &error))?;
        if !registered_alias(tx, database, entry, alias).await? {
            return Err("Managed file alias conflicts with an existing identity".into());
        }
    }
    Ok(())
}

fn io_failure(stage: &str, error: io::Error) -> String {
    format!("{stage}: {error}")
}

fn sql_failure(database: &Settings, stage: &str, error: &galaris_database::Error) -> String {
    if let Some(pg) = error.as_database_error() {
        return format!("{stage}: SQLSTATE {}", pg.code().as_deref().unwrap_or("unknown"));
    }
    format!("{stage}: {}", database.diagnostic(error))
}
