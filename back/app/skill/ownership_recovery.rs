//! Reconcile interrupted Skill ownership transfers against durable PostgreSQL receipts.

use std::{
    fs::{self, File},
    io::{ErrorKind, Read},
    path::{Path, PathBuf},
};

use galaris_database::{Postgres, Row, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::{
    dataset_merge::{Counts, transactional},
    native_data::ReconcileEvent,
};
use rustix::fs::{CWD, Mode, OFlags, RenameFlags, open, renameat_with};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::dbadmin::{MARKER_LIMIT, catalogue_lock, code, ensure_skills_root, fs_error, require_directory};

const BAD_MARKER: &str = "Invalid pending Skill ownership marker; originals retained";
const CONFLICT: &str = "Ownership recovery found conflicting identity; originals retained";
const NO_ORIGINAL: &str = "Ownership recovery cannot locate its source package; originals retained";
const CHANGED_TARGET: &str = "Ownership recovery found changed destination files; originals retained";

struct Marker {
    operation: String,
    skill: i32,
    owner: i32,
    source_owner: Option<i32>,
    code: String,
    target_code: String,
    release: bool,
    digest: String,
}

impl Marker {
    fn decode(path: &Path, operation: &str) -> Result<Option<Self>, String> {
        let marker = path.join("state.json");
        match fs::symlink_metadata(&marker) {
            Ok(meta) if meta.is_file() && meta.len() <= MARKER_LIMIT => (),
            Ok(_) => return Err(BAD_MARKER.into()),
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(fs_error("inspect Skill ownership marker", error)),
        }
        let mut bytes = Vec::new();
        regular_file(&marker)?.take(MARKER_LIMIT + 1).read_to_end(&mut bytes)
            .map_err(|error| fs_error("read Skill ownership marker", error))?;
        if bytes.len() as u64 > MARKER_LIMIT {
            return Err(BAD_MARKER.into());
        }
        let value: Value = serde_json::from_slice(&bytes).map_err(|_| BAD_MARKER)?;
        let text = |key| value.get(key).and_then(Value::as_str).ok_or(BAD_MARKER);
        let slug = |key| {
            let item = text(key)?;
            (code(item) == Some(item)).then(|| item.to_owned()).ok_or(BAD_MARKER)
        };
        let positive = |number: &Value| {
            let raw = number.as_i64().and_then(|v| i32::try_from(v).ok())
                .or_else(|| number.as_str()?.parse().ok());
            raw.filter(|v| *v > 0).ok_or(BAD_MARKER)
        };
        if text("operation")? != operation {
            return Err(BAD_MARKER.into());
        }
        let release = match value.get("direction").map(Value::as_str) {
            None | Some(Some("release")) => true,
            Some(Some("assign")) => false,
            _ => return Err(BAD_MARKER.into()),
        };
        let owner = positive(value.get("owner").ok_or(BAD_MARKER)?)?;
        let source_owner = match value.get("source_owner") {
            Some(other) if !other.is_null() => Some(positive(other)?),
            _ => None,
        };
        if (release && source_owner.is_some_and(|source| source != owner))
            || (!release && source_owner == Some(owner))
        {
            return Err(BAD_MARKER.into());
        }
        let digest = text("digest")?;
        if digest.len() != 64 || !digest.bytes().all(lower_hex) {
            return Err(BAD_MARKER.into());
        }
        Ok(Some(Self {
            operation: operation.to_owned(), skill: positive(value.get("skill_id").ok_or(BAD_MARKER)?)?,
            owner, source_owner, code: slug("code")?, target_code: slug("target_code")?,
            release, digest: digest.to_owned(),
        }))
    }

    fn from_owner(&self) -> Option<i32> {
        if self.release { Some(self.owner) } else { self.source_owner }
    }

    fn to_owner(&self) -> Option<i32> {
        (!self.release).then_some(self.owner)
    }
}

fn lower_hex(byte: u8) -> bool {
    matches!(byte, b'0'..=b'9' | b'a'..=b'f')
}

fn canonical_uuid(value: &str) -> bool {
    value.len() == 36 && value.bytes().enumerate().all(|(index, byte)| {
        if matches!(index, 8 | 13 | 18 | 23) { byte == b'-' } else { lower_hex(byte) }
    })
}

fn operation_directories(base: &Path) -> Result<Vec<(String, PathBuf)>, String> {
    if !require_directory(base)? {
        return Ok(Vec::new());
    }
    let entries = fs::read_dir(base).map_err(|error| fs_error("list Skill ownership staging", error))?;
    let mut directories = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| fs_error("read Skill ownership staging", error))?;
        let file_name = entry.file_name();
        let kind = entry.file_type().map_err(|error| fs_error("inspect Skill ownership staging", error))?;
        if kind.is_symlink() || (kind.is_dir() && !file_name.to_str().is_some_and(canonical_uuid)) {
            return Err("Invalid Skill ownership staging directory; originals retained".into());
        }
        if kind.is_dir() {
            directories.push((file_name.into_string().map_err(|_| BAD_MARKER)?, entry.path()));
        }
    }
    directories.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(directories)
}

pub(super) fn regular_file(path: &Path) -> Result<File, String> {
    let descriptor = open(path, OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC, Mode::empty())
        .map_err(|error| format!("open Skill ownership file without following links: {error}"))?;
    let file = File::from(descriptor);
    if !file.metadata().map_err(|error| fs_error("inspect Skill ownership file", error))?.is_file() {
        return Err("Invalid Skill ownership file; originals retained".into());
    }
    Ok(file)
}

fn tree_digest(base: &Path) -> Result<String, String> {
    // Match storage._release_tree_digest: relative paths in component order,
    // with lowercase SHA-256 hex of each file appended to its UTF-8 name.
    let mut pending = vec![base.to_path_buf()];
    let mut files = Vec::new();
    while let Some(path) = pending.pop() {
        let entries = fs::read_dir(path).map_err(|error| fs_error(CHANGED_TARGET, error))?;
        for entry in entries {
            let entry = entry.map_err(|error| fs_error(CHANGED_TARGET, error))?;
            let kind = entry.file_type().map_err(|error| fs_error(CHANGED_TARGET, error))?;
            if kind.is_dir() {
                pending.push(entry.path());
            } else if kind.is_file() {
                files.push(entry.path());
            } else {
                return Err(CHANGED_TARGET.into());
            }
        }
    }
    files.sort();
    let mut tree_hash = Sha256::new();
    let mut buffer = vec![0; 256 * 1024];
    for path in files {
        let relative = path.strip_prefix(base).ok().and_then(Path::to_str).ok_or(CHANGED_TARGET)?;
        let mut file = regular_file(&path)?;
        let mut hash = Sha256::new();
        loop {
            let read = file.read(&mut buffer).map_err(|error| fs_error(CHANGED_TARGET, error))?;
            if read == 0 {
                break;
            }
            hash.update(&buffer[..read]);
        }
        tree_hash.update(relative.as_bytes());
        tree_hash.update(hex::encode(hash.finalize()).as_bytes());
    }
    Ok(hex::encode(tree_hash.finalize()))
}

pub(super) fn package_path(root: &Path, owner: Option<i32>, code: &str) -> Result<PathBuf, String> {
    let mut parent = root.to_path_buf();
    if let Some(owner) = owner {
        parent.push(".personal");
        require_directory(&parent)?;
        parent.push(owner.to_string());
        require_directory(&parent)?;
    }
    Ok(parent.join(code))
}

pub(super) fn sync_directory(path: &Path) -> Result<(), String> {
    let descriptor = open(path, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::empty())
        .map_err(|error| format!("open Skill ownership directory for synchronization: {error}"))?;
    File::from(descriptor).sync_all().map_err(|error| fs_error("synchronize Skill ownership directory", error))
}

fn rename_owned(source: &Path, destination: &Path) -> Result<(), String> {
    renameat_with(CWD, source, CWD, destination, RenameFlags::NOREPLACE)
        .map_err(|error| format!("move Skill ownership path without overwriting existing bytes: {error}"))?;
    sync_directory(destination.parent().ok_or(CONFLICT)?)?;
    sync_directory(source.parent().ok_or(CONFLICT)?)
}

fn retire(operation: &Path, cleanup: &Path) -> Result<(), String> {
    if !require_directory(cleanup)? {
        fs::create_dir(cleanup).map_err(|error| fs_error("create Skill ownership cleanup directory", error))?;
        sync_directory(cleanup.parent().ok_or(CONFLICT)?)?;
    }
    let destination = cleanup.join(operation.file_name().ok_or(BAD_MARKER)?);
    // After this atomic move replay can garbage-collect the finished operation,
    // even if the process stopped halfway through recursively removing it.
    rename_owned(operation, &destination)?;
    fs::remove_dir_all(destination).map_err(|error| fs_error("finish Skill ownership cleanup", error))?;
    sync_directory(cleanup)
}

fn rollback(root: &Path, operation: &Path, intent: &Marker) -> Result<(), String> {
    let source = package_path(root, intent.from_owner(), &intent.code)?;
    let target = package_path(root, intent.to_owner(), &intent.target_code)?;
    let original = operation.join("original");
    let quarantined = operation.join("rollback-target");

    let source_present = require_directory(&source)?;
    let original_present = require_directory(&original)?;
    let target_present = require_directory(&target)?;
    let quarantined_present = require_directory(&quarantined)?;
    if source_present && original_present {
        return Err("Ownership recovery found a conflicting source directory; originals retained".into());
    }
    if !source_present && !original_present {
        return Err(NO_ORIGINAL.into());
    }
    if target_present {
        if quarantined_present || tree_digest(&target)? != intent.digest {
            return Err(CHANGED_TARGET.into());
        }
        // Do not unlink a package piecemeal. Quarantine the verified target
        // inside its own operation first, so replay sees a stable crash point.
        rename_owned(&target, &quarantined)?;
    }
    if original_present {
        let source_parent = source.parent().ok_or(CONFLICT)?;
        fs::create_dir_all(source_parent).map_err(|error| fs_error("prepare restored Skill location", error))?;
        rename_owned(&original, &source)?;
    }
    Ok(())
}

async fn committed(
    database: &Settings, tx: &mut Transaction<'_, Postgres>, intent: &Marker,
) -> Result<(bool, bool), String> {
    let error = |stage, error| format!("{stage}: {}", database.diagnostic(&error));
    let mut owners: Vec<i32> = [intent.from_owner(), intent.to_owner()].into_iter().flatten().collect();
    owners.sort_unstable();
    for owner in owners {
        let _: Option<i32> = query_scalar("SELECT id FROM public.agents WHERE id = $1 FOR UPDATE")
            .bind(owner).fetch_optional(&mut **tx).await.map_err(|cause| error("lock Skill owner", cause))?;
    }
    let record = query(
        "SELECT owner_agent_id, code, deleted_at IS NOT NULL AS deleted, system
         FROM public.skills WHERE id = $1 FOR UPDATE",
    ).bind(intent.skill).fetch_optional(&mut **tx).await
        .map_err(|cause| error("read Skill ownership record", cause))?
        .ok_or("Ownership recovery cannot find its package; originals retained")?;
    let receipt = query(
        "SELECT skill_id, owner_agent_id, source_code, target_code, direction
         FROM public.skill_ownership_releases WHERE id = $1::uuid",
    ).bind(&intent.operation).fetch_optional(&mut **tx).await
        .map_err(|cause| error("read Skill ownership receipt", cause))?;
    if let Some(receipt) = &receipt {
        let matches = receipt.try_get::<i32, _>("skill_id").ok() == Some(intent.skill)
            && receipt.try_get::<i32, _>("owner_agent_id").ok() == Some(intent.owner)
            && receipt.try_get::<&str, _>("source_code").ok() == Some(intent.code.as_str())
            && receipt.try_get::<&str, _>("target_code").ok() == Some(intent.target_code.as_str())
            && receipt.try_get::<&str, _>("direction").ok() == Some(if intent.release { "release" } else { "assign" });
        if !matches {
            return Err(CONFLICT.into());
        }
    }
    let settled = receipt.is_some();
    let expected_owner = if settled { intent.to_owner() } else { intent.from_owner() };
    let expected_code = if settled { &intent.target_code } else { &intent.code };
    let actual_owner: Option<i32> = record.try_get("owner_agent_id").map_err(|cause| error("read Skill owner", cause))?;
    let actual_code: &str = record.try_get("code").map_err(|cause| error("read Skill code", cause))?;
    if actual_owner != expected_owner || actual_code != expected_code
        || record.try_get::<bool, _>("system").map_err(|cause| error("read Skill system status", cause))?
    {
        return Err(CONFLICT.into());
    }
    if !settled {
        let target_occupied: bool = query_scalar(
            "SELECT EXISTS(SELECT 1 FROM public.skills WHERE id != $1
                AND owner_agent_id IS NOT DISTINCT FROM $2 AND code = $3)",
        ).bind(intent.skill).bind(intent.to_owner()).bind(&intent.target_code)
            .fetch_one(&mut **tx).await.map_err(|cause| error("verify Skill ownership destination", cause))?;
        if target_occupied {
            return Err(CONFLICT.into());
        }
    }
    let deleted = record.try_get("deleted").map_err(|cause| error("read Skill archival status", cause))?;
    Ok((settled, deleted))
}

pub(crate) async fn recover(
    database: &Settings, skill_root: &Path, lock: i64,
    report: &mut dyn FnMut(ReconcileEvent) -> Result<(), String>,
) -> Result<(), String> {
    transactional(database, async |tx| {
        catalogue_lock(database, tx, lock).await?;
        let root = ensure_skills_root(skill_root)?;
        let base = root.join(".staging");
        let cleanup = base.join("ownership-cleanup");
        let operations = operation_directories(&base.join("releases"))?
            .into_iter().map(|(id, path)| Marker::decode(&path, &id).map(|marker| (path, marker)))
            .collect::<Result<Vec<_>, _>>()?;
        for (id, path) in operation_directories(&cleanup)? {
            if operations.iter().any(|(operation, _)| operation.file_name().is_some_and(|name| name == id.as_str())) {
                return Err(CONFLICT.into());
            }
            fs::remove_dir_all(path).map_err(|error| fs_error("finish Skill ownership cleanup", error))?;
            sync_directory(&cleanup)?;
            report(ReconcileEvent::Progress)?;
        }
        for (operation, marker) in operations {
            if let Some(intent) = marker {
                let (settled, deleted) = committed(database, tx, &intent).await?;
                if settled {
                    let target = package_path(&root, intent.to_owner(), &intent.target_code)?;
                    if !require_directory(&target)? && !deleted {
                        return Err("Committed ownership conversion is missing its destination files; originals retained".into());
                    }
                } else {
                    rollback(&root, &operation, &intent)?;
                }
            } else if require_directory(&operation.join("original"))?
                || require_directory(&operation.join("rollback-target"))?
            {
                return Err("Ownership release originals retained without their state marker".into());
            }
            retire(&operation, &cleanup)?;
            report(ReconcileEvent::Progress)?;
        }
        Ok(Counts::default())
    }).await.map(|_| ())
}
