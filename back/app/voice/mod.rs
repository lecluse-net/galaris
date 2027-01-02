use crate::modules::Module;

/// Dream checks both foreground workloads in one fresh statement.
pub(crate) const HAS_ACTIVE_VOICE_CALLS: &str =
    "EXISTS(SELECT FROM public.voice_sessions WHERE status='ACTIVE' AND deleted_at IS NULL)";

pub(crate) mod browser;
pub(crate) mod listeners;
pub(crate) mod incoming;
pub(crate) mod round_requests;
mod deletion;
pub(crate) use deletion::resume_deletions;
mod hangup;
mod history;
pub(crate) use history::{inspect_locked_turn, inspect_turn};
#[cfg(any(test, galaris_coverage))]
pub(crate) mod history_notice;
#[cfg(not(any(test, galaris_coverage)))]
pub(crate) use galaris_app_voice::history_notice;
mod legacy_service_migration;
mod models;
pub(crate) mod ownership;
mod privileges;
pub(crate) mod realtime;
pub(crate) mod response_gate;
pub(crate) use history::routes as history_routes;
pub(crate) use legacy_service_migration::migrate_legacy_service;

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    ..Module::new("app.voice")
};
