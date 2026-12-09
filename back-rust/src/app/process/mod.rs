use crate::modules::Module;

mod bpmn_linear_compiler;
mod document_format_migration;
mod execution_plan;
pub(crate) mod external_discovery;
mod models;
mod privileges;
pub(crate) mod realtime;
mod run_access;
mod run_router;
mod scheduled_control;
pub(crate) mod scheduled_admission;
pub(crate) mod scheduled_definition;
mod scheduled_run_router;
pub(crate) mod setup_status;
pub(crate) mod scheduled_status;
pub(crate) mod scheduled_worker;
mod sharing_router;

pub(crate) fn routes() -> axum::Router<crate::core::http::AppState> {
    scheduled_run_router::routes()
        .merge(run_router::routes())
        .merge(scheduled_control::routes())
        .merge(sharing_router::routes())
}

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    actions: &[&document_format_migration::TRANSFER],
    ..Module::new("app.process")
};
