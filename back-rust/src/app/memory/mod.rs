use crate::{core::http::AppState, modules::Module};
use axum::Router;

mod cleanup_journal;
pub(crate) mod contact_projection;
mod forgetting;
mod item_router;
mod items;
mod legacy_cleanup;
mod managed_cleanup;
mod models;
mod privileges;
mod projection;
mod recall;
mod reference_integrity;
mod router;
mod storage_retention;
pub(crate) mod topic_projection;

pub(crate) use forgetting::{ContactForgetError, ContactForgetOutcome, forget_contact_memories};
#[cfg(target_os = "linux")]
pub(crate) use legacy_cleanup::{LegacyCleanup, process_legacy_cleanup};
#[cfg(target_os = "linux")]
pub(crate) use managed_cleanup::{ManagedCleanup, process_managed_cleanup};
#[cfg(target_os = "linux")]
pub(crate) use storage_retention::protect_storage_orphan;

pub(crate) fn routes() -> Router<AppState> {
    router::routes().merge(item_router::routes())
}

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    actions: &[&reference_integrity::PREPARE],
    reconcilers: &[&cleanup_journal::STORAGE_CLEANUP],
    ..Module::new("app.memory")
};
