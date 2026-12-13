use crate::modules::Module;

pub(crate) async fn has_active_voice_calls(db: &mut sqlx::PgConnection) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.voice_sessions
         WHERE status='ACTIVE' AND deleted_at IS NULL)",
    )
    .fetch_one(db)
    .await
}

pub(crate) mod browser;
pub(crate) mod listeners;
mod deletion;
pub(crate) use deletion::resume_deletions;
mod hangup;
mod history;
pub(crate) use history::inspect_turn;
pub(crate) mod history_notice;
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
