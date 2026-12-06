use crate::modules::Module;

#[cfg(target_os = "linux")]
mod image;
mod models;

#[cfg(target_os = "linux")]
pub(crate) use image::{ImageReadError, read_immutable_image};

pub(crate) fn configured_image_root() -> Option<std::path::PathBuf> {
    std::env::var_os("GALARIS_FILE_ROOT")
        .map(std::path::PathBuf::from)
        .filter(|root| root.is_absolute())
}

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    ..Module::new("core.storage")
};
