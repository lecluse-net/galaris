//! Work execution, scheduling, recovery and projections of run results.
use crate::app::work::{control, has_manual_hold, process_origin};

pub(crate) mod goal_outcome;
pub(crate) mod realtime;
pub(crate) mod resources;
pub(crate) mod result_content;
pub(crate) mod scheduled_admission;
pub(crate) use native_text::lock_idle_agent;
pub(crate) mod service_deleted;
pub(crate) use service_deleted::{ProcessResult, resolve_process_await};
#[cfg(test)]
#[path = "../tests/work/process_await_tests.rs"]
mod process_await_tests;
pub(crate) mod skill_admission;
mod skill_generation;

mod calls;
mod collaboration;
pub(crate) mod execution;
pub(crate) mod inference;
pub(crate) mod legacy_recovery;
mod native_budget;
mod native_control;
#[cfg(test)]
pub(crate) use native_control::{control_execution, execution_controls};
mod native_cost;
mod native_create;
pub(crate) use native_create::admit_mail;
pub(crate) use native_create::{admitted_scope, dispatch_process_wait};
mod native_edit;
mod native_plan;
pub(crate) use native_plan::planner_evaluation_prompt;
mod native_read;
mod native_recovery;
mod native_retention;
pub(crate) mod native_router;
pub(crate) mod native_text;
pub(crate) use native_text::legacy_dispatch;
mod native_timing;
pub(crate) use native_timing::round_timings;
pub(crate) mod progress;
mod project;
pub(crate) use project::{attach_project, authorize_project_report, enqueue_project_work, project_report};

pub(crate) use native_read::{
    MemoryCapture, inspect_workflow_work_items, lock_execution_evidence, memory_capture,
};
pub(crate) use native_retention::release_goal_judgement_for_terminal_work;
pub(crate) use native_text::{LaunchError, chat_admission};
