use crate::modules::Module;

/// A paused Work or one waiting for its retry deadline does not block maintenance.
pub(crate) const HAS_ACTIVE_WORK: &str = "EXISTS(
    SELECT FROM public.work WHERE deleted_at IS NULL
      AND status IN ('CREATE','DISPATCH','EXEC','PLAN') AND NOT paused
      AND ((lease_token IS NOT NULL AND lease_expires_at>statement_timestamp())
           OR next_attempt_at IS NULL OR next_attempt_at<=statement_timestamp())
)";

pub(crate) mod control;
pub(crate) mod questions;
mod dbadmin;
pub(crate) mod file_links;
mod models;
pub(crate) mod native_read;
pub(crate) mod providers;
mod privileges;
mod references;
pub(crate) mod router;
pub(crate) use references::{
    apply_live_topic, move_topic_items, reassign_retired_topic, replace_contact_reference,
};
pub(crate) mod process_origin;
pub(crate) mod replacement_worker;
pub(crate) mod scheduled_status;

pub(crate) use control::{Control, control_wakeup};
#[cfg(target_os = "linux")]
pub(crate) use native_read::message_work_label;
pub(crate) use native_read::{
    HarnessBlockers, active_browser_owners, agent_result_language, browser_search_language, analysis_attempts, browse_files,
    file_memory_allowed, file_memory_scope, harness_blockers, lineage_parents, lock_agent_source,
    lock_mail_work_owner, lock_managed_revision, lock_plan, mail_operations, memory_scope,
    requested_mail_operations, review_sources, room_page, room_page_sql, room_tree_sql, source_requester,
};
pub(crate) use process_origin::lock_process_origin;

// Match the durable Work representation shared with the Python scheduler.
pub(crate) fn has_manual_hold(reasons: &[serde_json::Value]) -> bool {
    reasons
        .iter()
        .filter_map(serde_json::Value::as_str)
        .any(|reason| reason == "user" || reason.starts_with("agent:"))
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

pub(crate) const TOOL_INVENTORY: &str = include_str!("tools.json");
