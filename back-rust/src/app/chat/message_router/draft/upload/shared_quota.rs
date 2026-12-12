//! Coordinate publication of anonymous Rust stages with Python's
//! app.chat.storage.write_bounded_chunk on the shared Linux volume.
use super::{Error, Rejection, Tx, full};
use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn lock(root: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(root.join(".capacity.lock"))?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.nlink() != 1 {
        return Err(io::Error::other("Invalid shared Chat lock"));
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => return Err(error.into()),
        }
    }
}

fn stored_bytes(roots: [PathBuf; 2]) -> io::Result<u64> {
    let mut pending = Vec::from(roots);
    let mut total = 0u64;
    while let Some(directory) = pending.pop() {
        for entry in std::fs::read_dir(directory)? {
            let entry = entry?;
            let metadata = entry.metadata()?;
            let name = entry.file_name();
            if metadata.is_dir() && name != ".migration" {
                pending.push(entry.path());
            } else if metadata.is_file() && name != ".store-uuid" && name != ".capacity.lock" {
                total = total.saturating_add(metadata.len());
            }
        }
    }
    Ok(total)
}

pub(super) async fn acquire(
    db: &mut Tx<'_>,
    chat: PathBuf,
    files: PathBuf,
    incoming: u64,
) -> Result<File, Error> {
    // Shared files held solely by other domains are exempt. Include legacy
    // Chat bytes, abandoned files and Python's visible in-progress uploads.
    let (maximum, excluded) = sqlx::query_as::<_, (Option<String>, i64)>(
        "SELECT (SELECT value FROM public.params WHERE name='GALARIS_INTERNAL_MESSENGER_MAX_BYTES'),
                coalesce(sum(f.size_bytes),0)::bigint FROM public.files f
         WHERE f.backend='disk' AND f.deleted_at IS NULL AND NOT EXISTS (
             SELECT FROM public.file_aliases a WHERE a.file_id=f.id
               AND (starts_with(a.uri,'chat://') OR starts_with(a.uri,'chat-draft://'))
         )",
    )
    .fetch_one(&mut **db)
    .await?;
    let maximum = maximum
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|v| *v >= 1_000_000)
        .unwrap_or(10_000_000_000);
    let (guard, bytes) = tokio::task::spawn_blocking(move || -> io::Result<_> {
        let guard = lock(&chat)?;
        // Python can link and remove a completed .part outside the lock.
        // Retry the scan instead of missing both names in the same directory.
        let bytes = match stored_bytes([chat.clone(), files.clone()]) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => stored_bytes([chat, files])?,
            result => result?,
        };
        Ok((guard, bytes))
    })
    .await
    .map_err(|_| Rejection::Unavailable)?
    .map_err(|_| Rejection::Unavailable)?;
    if bytes
        .saturating_sub(excluded as u64)
        .saturating_add(incoming)
        > maximum
    {
        return Err(full());
    }
    // Hold the lock through link and DB commit, including client disconnects.
    Ok(guard)
}

#[test]
fn draft_capacity_counts_legacy_and_pending_bytes_under_the_python_lock() {
    let root = std::env::temp_dir().join(format!("chat-quota-{}", uuid::Uuid::new_v4()));
    let chat = root.join("chat");
    let files = root.join("files");
    std::fs::create_dir_all(chat.join(".migration")).unwrap();
    std::fs::create_dir_all(files.join("ab")).unwrap();
    let path = chat.join(".capacity.lock");
    let writer = File::create(&path).unwrap();
    std::fs::write(chat.join("legacy"), b"abc").unwrap();
    std::fs::write(chat.join(".migration/copy"), b"abc").unwrap();
    std::fs::write(files.join(".store-uuid"), b"ignored").unwrap();
    std::fs::write(files.join("ab/pending.part"), b"defg").unwrap();
    std::os::unix::fs::symlink(&files, chat.join("other")).unwrap();
    let guard = lock(&chat).unwrap();
    assert!(matches!(writer.try_lock(), Err(TryLockError::WouldBlock)));
    assert_eq!(stored_bytes([chat, files]).unwrap(), 7);
    drop(guard);
    writer.try_lock().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}
