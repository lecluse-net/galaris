use crate::modules::Module;
mod compose;
#[cfg(target_os="linux")]
mod sealed;
#[cfg(target_os="linux")]
pub(crate) use sealed::sealed_file;
pub(crate) use compose::{standalone_storage_overlay, storage_overlay, validate_standalone_compose, validate_backend_environment};

#[cfg(target_os = "linux")]
mod disk;
#[cfg(target_os = "linux")]
pub(crate) use disk::chat;
#[cfg(target_os = "linux")]
mod identity;
#[cfg(target_os = "linux")]
mod image;
#[cfg(target_os = "linux")]
mod lifecycle;
mod registry;
mod models;

#[cfg(target_os = "linux")]
pub(crate) use disk::{bind_writable_legacy_root, remove_thumbnail, unlink_legacy_uuid};
#[cfg(target_os = "linux")]
pub(crate) use disk::{link_anonymous, open_path, open_root};
#[cfg(target_os = "linux")]
pub(crate) use disk::{
    DiskError, DiskIdentity, StagedFile, file_key, parse_resource_limit, read_immutable_file,
    read_memory_resource, verify_disk_file,
};
#[cfg(target_os = "linux")]
pub(crate) use registry::{
    DerivativeWrite, FileRegistration, derivative, derivative_status, store_derivative,
};
pub(crate) use registry::{
    FileLock, Manifest, add_alias, add_aliases, alias_prefixes, has_alias, lock_alias, lock_files,
    lock_image, lock_manifest, rename_file,
};
#[cfg(target_os = "linux")]
pub(crate) use image::{ImageReadError, read_immutable_image};
#[cfg(target_os = "linux")]
pub(crate) use lifecycle::{
    PurgeError, PurgeOutcome, purge_orphaned_file,
    purge_retired_file, retire_aliases, retire_file_reference, retire_file_references,
};

/// A display name is mutable metadata, never a storage key or a relative path.
pub(crate) fn display_name(input: &str) -> Option<String> {
    // public.files.name is varchar(512).
    display_component(input).filter(|name| name.chars().count() <= 512)
}

/// A remote name is a single component. Its provider owns the size rules.
pub(crate) fn display_component(input: &str) -> Option<String> {
    use unicode_normalization::UnicodeNormalization;
    let name: String = input.trim().nfc().collect();
    if name.is_empty()
        || matches!(name.as_str(), "." | "..")
        || name.contains(['/', '\\'])
        || name.chars().any(char::is_control)
    {
        return None;
    }
    Some(name)
}

#[test]
fn file_display_names_preserve_unicode_without_path_components() {
    assert_eq!(display_name("  Cafe\u{301}.png  ").as_deref(), Some("Café.png"));
    for invalid in ["", " . ", "..", "a/b", "a\\b", "a\u{7f}b", "a\nb"] {
        assert!(display_name(invalid).is_none());
        assert!(display_component(invalid).is_none());
    }
    assert_eq!(display_name(&"e\u{301}".repeat(500)), Some("é".repeat(500)));
    assert_eq!(display_name(&"e\u{301}".repeat(512)), Some("é".repeat(512)));
    assert!(display_name(&"é".repeat(513)).is_none());
    assert_eq!(
        display_component(&"e\u{301}".repeat(513)),
        Some("é".repeat(513))
    );
}

pub(crate) fn configured_image_root() -> Option<std::path::PathBuf> {
    configured_file_root()
}

pub(crate) fn configured_file_root() -> Option<std::path::PathBuf> {
    std::env::var_os("GALARIS_FILE_ROOT")
        .map(std::path::PathBuf::from)
        .filter(|root| root.is_absolute())
}

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    #[cfg(target_os = "linux")]
    reconcilers: &[&identity::RECONCILER],
    ..Module::new("core.storage")
};
