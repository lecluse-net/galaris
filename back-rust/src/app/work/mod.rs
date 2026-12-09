use crate::modules::Module;

pub(crate) mod goal_outcome;
pub(crate) mod realtime;
pub(crate) mod scheduled_admission;
pub(crate) mod scheduled_status;

mod dbadmin;
pub(crate) mod execution;
pub(crate) mod inference;
mod models;
mod native_budget;
mod native_control;
mod native_cost;
mod native_create;
mod native_edit;
mod native_plan;
mod native_read;
mod native_retention;
pub(crate) mod native_router;
pub(crate) mod native_text;
mod native_timing;
mod privileges;

pub(crate) use native_retention::release_goal_judgement_for_terminal_work;
pub(crate) use native_text::{LaunchError, chat_admission};

// Match the durable Work representation shared with the Python scheduler.
fn has_manual_hold(reasons: &[serde_json::Value]) -> bool {
    reasons.iter().filter_map(serde_json::Value::as_str).any(|reason| {
        reason == "user" || reason.starts_with("agent:")
    })
}

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    enums: models::ENUMS,
    privileges: privileges::DEFINITIONS,
    actions: &[&dbadmin::RENAME_PERSISTED_DOMAIN],
    schema_projections: &[(
        dbadmin::RENAME_PERSISTED_DOMAIN.key,
        dbadmin::RENAME_PREVIEW,
    )],
    ..Module::new("app.work")
};
