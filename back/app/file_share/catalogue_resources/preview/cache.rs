//! The shared thumbnail store is only consulted after live authorization.
//! Match core.preview.thumbnails sharding and publish atomically.
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Cursor, Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::LazyLock,
};
use tokio::sync::{Mutex, MutexGuard};
use uuid::Uuid;

const MAX: usize = 5 * 1024 * 1024;
static LOCKS: LazyLock<[Mutex<()>; 64]> = LazyLock::new(|| std::array::from_fn(|_| Mutex::new(())));

pub(crate) async fn generation(key: &str) -> MutexGuard<'static, ()> {
    LOCKS[Sha256::digest(key)[0] as usize % LOCKS.len()]
        .lock()
        .await
}

pub(crate) fn root() -> PathBuf {
    std::env::var_os("GALARIS_THUMBNAIL_ROOT")
        .map(PathBuf::from)
        .filter(|root| root.is_absolute())
        .unwrap_or_else(|| PathBuf::from("/data/thumbnails"))
}

fn path(root: &Path, key: &str) -> PathBuf {
    let digest = hex::encode(Sha256::digest(key.as_bytes()));
    root.join(&digest[..2])
        .join(&digest[2..4])
        .join(format!("{digest}.webp"))
}

pub(crate) fn bytes(path: &Path) -> Option<Vec<u8>> {
    let input = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    if !input.metadata().ok()?.is_file() {
        return None;
    }
    let mut data = Vec::new();
    input.take((MAX + 1) as u64).read_to_end(&mut data).ok()?;
    (1..=MAX).contains(&data.len()).then_some(data)
}

fn lookup(root: &Path, key: &str) -> Option<Vec<u8>> {
    let current = path(root, key);
    if let Some(data) = bytes(&current) {
        return Some(data);
    }
    let old = root.join(current.file_stem()?).with_extension("png");
    let png = bytes(&old)?;
    let (w, h) = image::ImageReader::with_format(Cursor::new(&png), image::ImageFormat::Png)
        .into_dimensions()
        .ok()?;
    if w.checked_mul(h)? > 40_000_000 {
        return None;
    }
    let image = image::load_from_memory_with_format(&png, image::ImageFormat::Png).ok()?;
    let image = if w > 320 || h > 320 {
        image.thumbnail(320, 320)
    } else {
        image
    };
    let mut result = Cursor::new(Vec::new());
    image.write_to(&mut result, image::ImageFormat::WebP).ok()?;
    let data = result.into_inner();
    if data.len() > MAX {
        return None;
    }
    if publish(&current, &data, false).is_ok() {
        let _ = fs::remove_file(old);
        return bytes(&current).or(Some(data));
    }
    Some(data)
}

pub(super) fn publish(path: &Path, data: &[u8], replace: bool) -> io::Result<()> {
    let dir = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(".thumbnail-{}", Uuid::new_v4()));
    let mut file = fs::OpenOptions::new()
        .mode(0o644)
        .create_new(true)
        .write(true)
        .open(&tmp)?;
    let result = (|| {
        file.write_all(data)?;
        file.sync_all()?;
        if replace {
            fs::rename(&tmp, path)
        } else {
            match fs::hard_link(&tmp, path) {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(()),
                result => result,
            }
        }
    })();
    let _ = fs::remove_file(tmp);
    result
}

pub(crate) async fn read(root: &Path, key: &str) -> Option<Vec<u8>> {
    let root = root.to_path_buf();
    let key = key.to_owned();
    tokio::task::spawn_blocking(move || lookup(&root, &key))
        .await
        .ok()
        .flatten()
}

/// Listing a message may touch eight references. Check the same bounds as
/// the reader without loading all the images or converting legacy PNGs.
pub(crate) async fn available(root: &Path, key: &str) -> bool {
    let current = path(root, key);
    let Some(stem) = current.file_stem() else {
        return false;
    };
    let legacy = root.join(stem).with_extension("png");
    for candidate in [current, legacy] {
        if tokio::fs::symlink_metadata(candidate)
            .await
            .is_ok_and(|info| info.is_file() && (1..=MAX as u64).contains(&info.len()))
        {
            return true;
        }
    }
    false
}

pub(crate) async fn write(root: &Path, key: &str, data: &[u8]) -> bool {
    if data.is_empty() || data.len() > MAX {
        return false;
    }
    let path = path(root, key);
    let data = data.to_vec();
    if !matches!(
        tokio::task::spawn_blocking(move || publish(&path, &data, true)).await,
        Ok(Ok(()))
    ) {
        tracing::warn!("Failed to publish catalogue thumbnail");
        return false;
    }
    true
}

#[test]
fn legacy_png_is_migrated_without_overwriting_a_newer_thumbnail() {
    let root = std::env::temp_dir().join(format!("thumb-{}", Uuid::new_v4()));
    fs::create_dir(&root).unwrap();
    let target = path(&root, "synthetic");
    let legacy = root.join(target.file_stem().unwrap()).with_extension("png");
    image::RgbImage::new(1, 1).save(&legacy).unwrap();
    let image = lookup(&root, "synthetic").unwrap();
    assert!(image.starts_with(b"RIFF"));
    assert!(!legacy.exists());
    assert_eq!(bytes(&target).unwrap(), image);
    publish(&target, b"new", true).unwrap();
    publish(&target, b"stale", false).unwrap();
    assert_eq!(lookup(&root, "synthetic").unwrap(), b"new");
    assert!(lookup(&root, "other").is_none());
    fs::remove_dir_all(root).unwrap();
}
