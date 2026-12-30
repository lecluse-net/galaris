use std::{
    ffi::CString,
    fs,
    os::unix::{ffi::OsStrExt, fs::symlink},
    path::{Path, PathBuf},
    sync::{Arc, Barrier},
};

use base64::{Engine, engine::general_purpose::STANDARD};
use sqlx::Connection;

use super::*;

struct Fixture {
    root: PathBuf,
    id: Uuid,
    manifest: Manifest,
    bytes: Vec<u8>,
}

impl Fixture {
    fn new() -> Self {
        let scratch = std::env::var_os("TMPDIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                let home = std::env::var_os("HOME").expect("set TMPDIR or HOME for storage tests");
                PathBuf::from(home).join(".codex/tmp/assistant")
            });
        let root = scratch.join(format!("galaris-storage-image-{}", Uuid::new_v4()));
        let id = Uuid::parse_str("12340000-0000-4000-8000-000000000001").unwrap();
        let store_id = Uuid::new_v4();
        let bytes = STANDARD.decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAACklEQVR4nGNgAAIAAAUAAen63NgAAAAASUVORK5CYII=").unwrap();
        let manifest = Manifest {
            store_id,
            storage_key: format!("12/34/{id}"),
            media_type: "image/png".into(),
            size_bytes: bytes.len() as i64,
            sha256: hex::encode(Sha256::digest(&bytes)),
        };
        fs::create_dir_all(root.join("12/34")).unwrap();
        fs::write(root.join(".store-uuid"), store_id.to_string()).unwrap();
        fs::write(root.join(&manifest.storage_key), &bytes).unwrap();
        Self {
            root,
            id,
            manifest,
            bytes,
        }
    }

    fn file(&self) -> PathBuf {
        self.root.join(format!("12/34/{}", self.id))
    }

    fn read(&self, max_bytes: usize) -> Result<ImmutableImage, ImageReadError> {
        read_image(&self.root, self.id, &self.manifest, max_bytes)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.root).unwrap();
    }
}

#[test]
fn verified_image_is_read_within_exact_remaining_budget() {
    let mut fixture = Fixture::new();
    let image = fixture.read(fixture.bytes.len()).unwrap();
    assert_eq!(image.bytes, fixture.bytes);
    assert_eq!(image.media_type, "image/png");
    assert!(matches!(
        fixture.read(fixture.bytes.len() - 1),
        Err(ImageReadError::TooLarge)
    ));

    let jpeg = STANDARD.decode("/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAgGBgcGBQgHBwcJCQgKDBQNDAsLDBkSEw8UHRofHh0aHBwgJC4nICIsIxwcKDcpLDAxNDQ0Hyc5PTgyPC4zNDL/wAALCAABAAEBAREA/8QAFAABAAAAAAAAAAAAAAAAAAAAAf/EABQQAQAAAAAAAAAAAAAAAAAAAAD/2gAIAQEAAD8AH//Z").unwrap();
    fs::write(fixture.file(), &jpeg).unwrap();
    fixture.manifest.size_bytes = jpeg.len() as i64;
    fixture.manifest.sha256 = hex::encode(Sha256::digest(&jpeg));
    fixture.manifest.media_type = "Image/JPEG".into();
    let image = fixture.read(jpeg.len()).unwrap();
    assert_eq!(image.bytes, jpeg);
    assert_eq!(image.media_type, "image/jpeg");
}

#[test]
fn altered_bytes_size_and_media_do_not_match_manifest() {
    let mut fixture = Fixture::new();
    fixture.manifest.size_bytes -= 1;
    assert!(matches!(
        fixture.read(256),
        Err(ImageReadError::InvalidContent)
    ));
    fixture.manifest.size_bytes += 1;
    fixture.manifest.media_type = "image/gif".into();
    assert!(matches!(
        fixture.read(256),
        Err(ImageReadError::UnsupportedMedia)
    ));
    fixture.manifest.media_type = "image/jpeg".into();
    // Even matching digest and size do not permit sending mislabeled bytes.
    assert!(matches!(
        fixture.read(256),
        Err(ImageReadError::InvalidContent)
    ));
    fixture.manifest.media_type = "image/png".into();
    let mut changed = fixture.bytes.clone();
    *changed.last_mut().unwrap() ^= 1;
    fs::write(fixture.file(), changed).unwrap();
    assert!(matches!(
        fixture.read(256),
        Err(ImageReadError::InvalidContent)
    ));
    fixture.manifest.storage_key = format!("12/34/../../{}", fixture.id);
    assert!(matches!(
        fixture.read(256),
        Err(ImageReadError::InvalidContent)
    ));
}

#[test]
fn root_marker_and_file_must_belong_to_the_bound_store() {
    let fixture = Fixture::new();
    let other = Fixture::new();
    assert!(matches!(
        read_image(&other.root, fixture.id, &fixture.manifest, 256),
        Err(ImageReadError::Unavailable)
    ));
    let symlinked_root = other.root.join("volume");
    symlink(&fixture.root, &symlinked_root).unwrap();
    assert!(matches!(
        read_image(&symlinked_root, fixture.id, &fixture.manifest, 256),
        Err(ImageReadError::Unavailable)
    ));
    fs::remove_file(fixture.file()).unwrap();
    symlink(other.file(), fixture.file()).unwrap();
    assert!(matches!(
        fixture.read(256),
        Err(ImageReadError::Unavailable)
    ));
    fs::remove_file(fixture.file()).unwrap();

    let key = CString::new(fixture.file().as_os_str().as_bytes()).unwrap();
    // SAFETY: key points to a valid NUL-terminated path until the call returns.
    assert_eq!(unsafe { libc::mkfifo(key.as_ptr(), 0o600) }, 0);
    assert!(matches!(
        fixture.read(256),
        Err(ImageReadError::Unavailable)
    ));

    let marker = fixture.root.join(".store-uuid");
    let moved_marker = other.root.join("other-marker");
    fs::rename(&marker, &moved_marker).unwrap();
    symlink(&moved_marker, &marker).unwrap();
    fs::remove_file(fixture.file()).unwrap();
    fs::write(fixture.file(), &fixture.bytes).unwrap();
    assert!(matches!(
        fixture.read(256),
        Err(ImageReadError::Unavailable)
    ));
}

#[test]
fn exchanging_a_shard_cannot_read_the_other_store() {
    let fixture = Fixture::new();
    let outside = Fixture::new();
    // The outside file matches all metadata. The real shard does not.
    fs::write(fixture.file(), vec![0; fixture.bytes.len()]).unwrap();
    let shard = fixture.root.join("12");
    let replacement = fixture.root.join("replacement");
    symlink(outside.root.join("12"), &replacement).unwrap();
    let barrier = Arc::new(Barrier::new(2));
    std::thread::scope(|scope| {
        let worker_barrier = barrier.clone();
        scope.spawn(move || {
            let shard = CString::new(shard.as_os_str().as_bytes()).unwrap();
            let replacement = CString::new(replacement.as_os_str().as_bytes()).unwrap();
            worker_barrier.wait();
            for _ in 0..256 {
                // SAFETY: both names remain NUL-terminated and live through the syscall.
                let exchanged = unsafe {
                    libc::renameat2(
                        libc::AT_FDCWD,
                        shard.as_ptr(),
                        libc::AT_FDCWD,
                        replacement.as_ptr(),
                        libc::RENAME_EXCHANGE,
                    )
                };
                assert_eq!(exchanged, 0);
            }
        });
        barrier.wait();
        for _ in 0..256 {
            assert!(matches!(
                fixture.read(256),
                Err(ImageReadError::Unavailable | ImageReadError::InvalidContent)
            ));
        }
    });
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL with the Rust schema"]
async fn postgres_immutable_image_requires_a_live_disk_manifest() {
    let fixture = Fixture::new();
    let dsn = std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap();
    let mut connection = PgConnection::connect(&dsn).await.unwrap();
    let mut tx = connection.begin().await.unwrap();
    sqlx::query("INSERT INTO public.file_stores (id, code) VALUES ($1, 'disk') ON CONFLICT (code) DO NOTHING")
        .bind(fixture.manifest.store_id).execute(&mut *tx).await.unwrap();
    let store_id: Uuid =
        sqlx::query_scalar("SELECT id FROM public.file_stores WHERE code = 'disk'")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    fs::write(fixture.root.join(".store-uuid"), store_id.to_string()).unwrap();
    assert!(matches!(
        read_from_db(&mut tx, &fixture).await,
        Err(ImageReadError::Unavailable)
    ));
    sqlx::query(
        "INSERT INTO public.files (id, name, media_type, size_bytes, sha256, backend, storage_key)
         VALUES ($1, 'Synthetic PNG', 'image/png', $2, $3, 'disk', $4)",
    )
    .bind(fixture.id)
    .bind(fixture.manifest.size_bytes)
    .bind(&fixture.manifest.sha256)
    .bind(&fixture.manifest.storage_key)
    .execute(&mut *tx)
    .await
    .unwrap();
    let image = read_from_db(&mut tx, &fixture).await.unwrap();
    assert_eq!(image.bytes, fixture.bytes);
    sqlx::query("UPDATE public.files SET deleted_at = now() WHERE id = $1")
        .bind(fixture.id)
        .execute(&mut *tx)
        .await
        .unwrap();
    assert!(matches!(
        read_from_db(&mut tx, &fixture).await,
        Err(ImageReadError::Unavailable)
    ));
    tx.rollback().await.unwrap();
}

async fn read_from_db(
    db: &mut PgConnection,
    fixture: &Fixture,
) -> Result<ImmutableImage, ImageReadError> {
    let root: &Path = &fixture.root;
    read_immutable_image(db, root, fixture.id, fixture.bytes.len()).await
}
