//! Retire disposable Document captures from the historical revision cache only.

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use galaris_database::{Postgres, Settings, Transaction};
use galaris_dbadmin::native_action::{ActionSpec, NativeAction, Trigger};
use galaris_storage::{legacy_read::native_resource_id, preview_cache::{self, Sweep}};

pub(super) struct ThumbnailPointer;

impl NativeAction for ThumbnailPointer {
    fn spec(&self) -> ActionSpec {
        ActionSpec {
            key: "app.memory.document_thumbnail_pointer", phase: "after_expand", required: true,
            checksum: "single-document-thumbnail-without-revision-sidecars-v1", compatible_checksums: &[],
            requires_schema: &["documents.thumbnail_id"],
            when_any: &[Trigger::TableAdded("documents"), Trigger::ColumnAdded("documents.thumbnail_id")],
        }
    }

    fn can_resume_on_current_schema(&self) -> bool {
        // The postcondition only needs the release cache mount, not historical rows.
        true
    }

    async fn satisfied(&self, _tx: &mut Transaction<'_, Postgres>, _database: &Settings) -> Result<bool, String> {
        sweep(Sweep::Inspect)
    }

    async fn apply(&self, _tx: &mut Transaction<'_, Postgres>, _database: &Settings, _completed: bool) -> Result<(), String> {
        sweep(Sweep::Remove).map(|_| ())
    }
}

fn sweep(mode: Sweep) -> Result<bool, String> {
    // Same release mount as Settings.GALARIS_THUMBNAIL_ROOT. Neither the
    // caller's delta nor a cache entry can select another filesystem root.
    preview_cache::clean(Path::new("/data/thumbnails"), "documents", mode, obsolete_capture)
        .map_err(|error| format!("inspect or retire legacy Document previews: {error}"))
}

fn obsolete_capture(name: &OsStr) -> bool {
    let path = Path::new(name);
    if path.extension() == Some(OsStr::new("png")) || name.as_bytes().ends_with(b".revision.json") {
        return true;
    }
    if path.extension() != Some(OsStr::new("webp")) {
        return false;
    }
    !path.file_stem().and_then(OsStr::to_str).is_some_and(|stem| native_resource_id(stem).is_ok())
}
