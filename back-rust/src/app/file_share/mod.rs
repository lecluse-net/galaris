use crate::modules::Module;

mod catalogue_binding;
mod catalogue_probe;
pub(crate) use catalogue_binding::catalogue_entries_sql;
pub(crate) use catalogue_probe::{CatalogueEntry, CatalogueProbeError, probe_catalogue};
mod console_browser;
pub(crate) mod console_proof;
pub(crate) mod documentation_navigation;
pub(crate) mod documentation_read;
mod documentation_uri;
mod media_admission;
mod media_console;
pub(crate) use media_admission::media_analysis_admission_sql;
pub(crate) use media_console::{ConsoleMediaCheck, ConsoleMediaObservation, probe_console_media};

/// Determine whether the exact attached Service named by `live.service_id`
/// could resolve through a File Share or Messenger provider. Configuration is
/// only a prerequisite for an external proof, never a successful proof.
pub(crate) fn configured_document_provider_sql() -> &'static str {
    include_str!("configured_document_provider.sql")
}
#[cfg(target_os = "linux")]
mod downloads;
#[cfg(target_os = "linux")]
pub(crate) mod managed;
#[cfg(target_os = "linux")]
mod operation_memos;
#[cfg(target_os = "linux")]
pub(crate) use managed::{ManagedDownload, open_owned as open_owned_managed_file};
#[cfg(target_os = "linux")]
pub(crate) use operation_memos::{
    lock_operation_memos, read_operation_memo, store_conversion_memo,
};
pub(crate) fn routes() -> axum::Router<crate::core::http::AppState> {
    let routes = console_browser::routes();
    #[cfg(target_os = "linux")]
    let routes = routes.merge(downloads::routes());
    routes
}
pub(crate) fn console_path(uri: &str) -> Option<String> {
    console_browser::uri::path(uri)
}
mod models;
mod privileges;

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    ..Module::new("app.file_share")
};
