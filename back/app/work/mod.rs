use crate::modules::Module;

/// A paused Work or one waiting for its retry deadline does not block maintenance.
pub(crate) const HAS_ACTIVE_WORK: &str = "EXISTS(
    SELECT FROM public.work WHERE deleted_at IS NULL
      AND status IN ('CREATE','DISPATCH','EXEC','PLAN') AND NOT paused
      AND ((lease_token IS NOT NULL AND lease_expires_at>statement_timestamp())
           OR next_attempt_at IS NULL OR next_attempt_at<=statement_timestamp())
)";

pub(crate) mod goal_outcome;
pub(crate) mod realtime;
pub(crate) mod replacement_worker;
pub(crate) mod resources;
pub(crate) mod result_content;
pub(crate) mod scheduled_admission;
pub(crate) mod scheduled_status;
pub(crate) use native_text::lock_idle_agent;
pub(crate) mod service_deleted;
pub(crate) use service_deleted::{ProcessResult, resolve_process_await};
#[cfg(test)]
#[path = "tests/process_await_tests.rs"]
mod process_await_tests;
mod process_origin;
pub(crate) use process_origin::lock_process_origin;
pub(crate) mod skill_admission;

mod collaboration;
mod control;
pub(crate) use control::{Control, control_wakeup};
mod dbadmin;
pub(crate) mod execution;
pub(crate) mod file_links;
pub(crate) mod legacy_recovery;
pub(crate) mod inference;
mod models;
mod native_budget;
mod native_control;
#[cfg(test)]
pub(crate) use native_control::{control_execution, execution_controls};
mod native_cost;
mod native_create;
pub(crate) use native_create::admit_mail;
pub(crate) use native_create::{admitted_scope, dispatch_process_wait};
mod native_edit;
pub(crate) use native_edit::{apply_live_topic, move_topic_items, reassign_retired_topic, replace_contact_reference};
mod native_plan;
pub(crate) use native_plan::planner_evaluation_prompt;
mod native_read;
#[cfg(target_os = "linux")]
pub(crate) use native_read::message_work_label;
mod native_recovery;
mod native_retention;
pub(crate) mod native_router;
pub(crate) mod native_text;
pub(crate) use native_text::legacy_dispatch;
mod native_timing;
pub(crate) use native_timing::round_timings;
mod privileges;
pub(crate) mod progress;
mod project;
pub(crate) use project::{attach_project, authorize_project_report, project_report};

pub(crate) use native_retention::release_goal_judgement_for_terminal_work;
pub(crate) use native_read::{
    MemoryCapture, file_memory_allowed, file_memory_scope, memory_capture, memory_scope,
    HarnessBlockers, active_browser_owners, agent_result_language, analysis_attempts, browse_files,
    harness_blockers, inspect_workflow_work_items, lineage_parents, lock_agent_source,
    lock_execution_evidence, lock_mail_work_owner, lock_managed_revision, lock_plan, mail_operations, requested_mail_operations,
    review_sources, room_page,
    room_tree_sql, source_requester,
};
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
