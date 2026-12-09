use crate::{core::http::AppState, modules::Module};
use axum::Router;

mod browse;
mod cleanup_journal;
#[cfg(target_os = "linux")]
mod cleanup_runtime;
pub(crate) mod contact_projection;
mod forgetting;
mod item_router;
mod items;
mod legacy_cleanup;
mod library_state;
mod managed_cleanup;
mod models;
mod privileges;
mod projection;
mod recall;
pub(crate) mod realtime;
mod reference_integrity;
mod router;
mod storage_retention;
pub(crate) mod topic_projection;

#[cfg(target_os = "linux")]
pub(crate) use cleanup_runtime::CleanupRoots;
pub(crate) use forgetting::{ContactForgetError, ContactForgetOutcome, forget_contact_memories};
#[cfg(target_os = "linux")]
pub(crate) use legacy_cleanup::LegacyCleanup;
#[cfg(all(test, target_os = "linux"))]
pub(crate) use legacy_cleanup::process_legacy_cleanup;
#[cfg(target_os = "linux")]
pub(crate) use managed_cleanup::{ManagedCleanup, process_managed_cleanup};
#[cfg(target_os = "linux")]
pub(crate) use storage_retention::protect_storage_orphan;

pub(crate) fn routes() -> Router<AppState> {
    router::routes()
        .merge(item_router::routes())
        .merge(coexist_routes())
        .merge(browse::routes())
}

/// Only fully ported library reads belong in the path-based coexistence proxy.
/// Browse still shares one path with search features that require Python.
pub(crate) fn coexist_routes() -> Router<AppState> {
    library_state::routes()
}

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    actions: &[&reference_integrity::PREPARE],
    reconcilers: &[&cleanup_journal::STORAGE_CLEANUP],
    ..Module::new("app.memory")
};
