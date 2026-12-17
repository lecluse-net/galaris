//! Private execution payloads. SQL owns their identity and authority. A file,
//! even one with a valid digest, is never evidence of a committed outcome.
use std::{
    fs::File,
    io::{self, Read, Write},
};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool};
use tokio::sync::Semaphore;
use uuid::Uuid;

use super::StoreError;

#[cfg(target_os = "linux")]
mod disk;
#[cfg(not(target_os = "linux"))]
#[path = "files/unavailable.rs"]
mod disk;
#[cfg(target_os = "linux")]
mod retention;
#[cfg(all(test, not(target_os = "linux")))]
pub(crate) use disk::cleanup_test_run;
#[cfg(not(target_os = "linux"))]
pub(crate) use disk::prune_orphans;
pub(crate) use disk::{RunDir, directory};
#[cfg(all(test, target_os = "linux"))]
pub(crate) use retention::prune_one;
#[cfg(target_os = "linux")]
pub(crate) use retention::prune_orphans;
#[cfg(all(test, target_os = "linux"))]
mod tests;
#[cfg(all(test, target_os = "linux"))]
pub(crate) use tests::cleanup_test_run;

// Keep the maximum size of a JSON payload in line with native Responses.
// Bound concurrent encoding/reading independently of the worker pool.
const MAX_JSON_BYTES: usize = 32 * 1024 * 1024;
static IO: Semaphore = Semaphore::const_new(4);

/// Take this lock *before* staging any payload for a new run, through the
/// owner's commit. The collector skips the run even on a retry of an old
/// rolled-back transaction. A hash collision only serializes two admissions.
pub(crate) async fn lock_admission(db: &mut PgConnection, run: Uuid) -> Result<(), StoreError> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('run:' || $1::uuid::text,0))")
        .bind(run)
        .execute(db)
        .await?;
    Ok(())
}

pub(crate) async fn write_input(run: Uuid, value: &Value) -> Result<Value, StoreError> {
    write(run, Payload::Input, value).await
}

pub(crate) async fn read_input(run: Uuid, reference: &Value) -> Result<Value, StoreError> {
    read(run, Payload::Input, reference).await
}

pub(crate) async fn write_result(
    run: Uuid,
    attempt: Uuid,
    value: &Value,
) -> Result<Value, StoreError> {
    write(run, Payload::Result(attempt), value).await
}

pub(crate) async fn read_result(
    run: Uuid,
    attempt: Uuid,
    reference: &Value,
) -> Result<Value, StoreError> {
    read(run, Payload::Result(attempt), reference).await
}

pub(crate) async fn write_blob(run: Uuid, value: &Value) -> Result<Value, StoreError> {
    write(run, Payload::Blob, value).await
}

pub(crate) async fn read_blob(run: Uuid, reference: &Value) -> Result<Value, StoreError> {
    read(run, Payload::Blob, reference).await
}

#[derive(Clone, Copy)]
enum Payload {
    Input,
    Result(Uuid),
    Blob,
}

impl Payload {
    fn name(self, digest: &str) -> Result<String, StoreError> {
        if !valid_digest(digest) {
            return Err(StoreError::storage());
        }
        match self {
            Self::Input => Ok("input.json".into()),
            // A transaction can roll back after staging a result. A new
            // candidate cannot overwrite the previous one, or vice versa.
            Self::Result(id) if !id.is_nil() => Ok(format!("{id}.{digest}.result.json")),
            Self::Result(_) => Err(StoreError::storage()),
            Self::Blob => Ok(format!("{digest}.blob.json")),
        }
    }
}

fn valid_digest(digest: &str) -> bool {
    digest.len() == 64
        && digest
            .bytes()
            .all(|c| c.is_ascii_digit() || matches!(c, b'a'..=b'f'))
}

fn digest(reference: &Value) -> Result<&str, StoreError> {
    reference
        .get("run_file")
        .and_then(Value::as_str)
        .filter(|s| valid_digest(s))
        .ok_or_else(StoreError::storage)
}

// Enforce the limit during serialization, before extending the buffer.
#[derive(Default)]
struct Encoded(Vec<u8>);

impl Write for Encoded {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > MAX_JSON_BYTES - self.0.len() {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

async fn write(run: Uuid, kind: Payload, value: &Value) -> Result<Value, StoreError> {
    let permit = IO.acquire().await.map_err(|_| StoreError::storage())?;
    let mut encoded = Encoded::default();
    serde_json::to_writer(&mut encoded, value).map_err(|_| StoreError::storage())?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let mut digest = hex::encode(Sha256::digest(&encoded.0));
        let name = kind.name(&digest)?;
        let dir = directory(run)?;
        if let Some(file) = dir.open(&name, false)? {
            // Reconcile publication after a failed commit without replacing
            // the named inode. A changed input is a different intention.
            let existing = bytes(file)?;
            if existing != encoded.0 {
                if !matches!(kind, Payload::Input) {
                    return Err(StoreError::storage());
                }
                // A retry can serialize the same JSON object in a different
                // key order. Preserve the digest of the original bytes.
                let decode = |bytes: &[u8]| {
                    serde_json::from_slice::<Value>(bytes).map_err(|_| StoreError::storage())
                };
                if decode(&existing)? != decode(&encoded.0)? {
                    return Err(StoreError::Conflict("Execution input already exists"));
                }
                digest = hex::encode(Sha256::digest(&existing));
            }
        } else {
            dir.publish(&name, &encoded.0)?;
        }
        dir.sync()?;
        Ok(json!({"run_file":digest}))
    })
    .await
    .map_err(|_| StoreError::storage())?
}

async fn read(run: Uuid, kind: Payload, reference: &Value) -> Result<Value, StoreError> {
    let expected = digest(reference)?.to_owned();
    let name = kind.name(&expected)?;
    let permit = IO.acquire().await.map_err(|_| StoreError::storage())?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let file = RunDir::existing(run)?
            .open(&name, false)?
            .ok_or_else(StoreError::storage)?;
        let data = bytes(file)?;
        if hex::encode(Sha256::digest(&data)) != expected {
            return Err(StoreError::storage());
        }
        serde_json::from_slice(&data).map_err(|_| StoreError::storage())
    })
    .await
    .map_err(|_| StoreError::storage())?
}

/// Price immutable payloads before a bounded scan. Use the same private
/// directory and digest-derived names as read(), never a caller-supplied path.
pub(super) async fn trace_size(
    run: Uuid,
    input: Option<&Value>,
    blobs: &[Option<&Value>],
) -> Result<u64, StoreError> {
    let mut names = Vec::new();
    if let Some(reference) = input {
        names.push(Payload::Input.name(digest(reference)?)?);
    }
    for reference in blobs.iter().flatten() {
        names.push(Payload::Blob.name(digest(reference)?)?);
    }
    if names.is_empty() {
        return Ok(0);
    }
    let permit = IO.acquire().await.map_err(|_| StoreError::storage())?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let dir = RunDir::existing(run)?;
        let mut total = 0;
        for name in names {
            let file = dir.open(&name, false)?.ok_or_else(StoreError::storage)?;
            total += size(&file)?;
        }
        Ok(total)
    })
    .await
    .map_err(|_| StoreError::storage())?
}

fn size(file: &File) -> Result<u64, StoreError> {
    let size = file.metadata().map_err(|_| StoreError::storage())?.len();
    if size > MAX_JSON_BYTES as u64 {
        return Err(StoreError::storage());
    }
    Ok(size)
}

fn bytes(mut file: File) -> Result<Vec<u8>, StoreError> {
    let size = size(&file)?;
    let mut bytes = vec![0; size as usize];
    file.read_exact(&mut bytes)
        .map_err(|_| StoreError::storage())?;
    if file.read(&mut [0]).map_err(|_| StoreError::storage())? != 0 {
        return Err(StoreError::storage());
    }
    Ok(bytes)
}
