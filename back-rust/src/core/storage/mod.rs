use crate::modules::Module;

#[cfg(target_os = "linux")]
mod disk;
#[cfg(target_os = "linux")]
mod identity;
#[cfg(target_os = "linux")]
mod image;
#[cfg(target_os = "linux")]
mod lifecycle;
mod models;

#[cfg(target_os = "linux")]
pub(crate) use disk::{bind_writable_legacy_root, unlink_legacy_uuid};
#[cfg(target_os = "linux")]
pub(crate) use disk::{DiskError, DiskIdentity, file_key, read_immutable_file};
#[cfg(target_os = "linux")]
pub(crate) use image::{ImageReadError, read_immutable_image};
#[cfg(target_os = "linux")]
pub(crate) use lifecycle::{
    OrphanPurgePage, PurgeError, PurgeOutcome, PurgeProtection, purge_orphaned_file,
    purge_orphaned_page, purge_retired_file, retire_file_reference, retire_file_references,
};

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
