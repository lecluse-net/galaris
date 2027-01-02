use crate::app::inference::contracts;
use crate::modules::Module;

pub(crate) mod dispatch_output;

pub(crate) mod claude {
    pub(crate) use crate::bridge::claude_agent::{
        ApprovalReceipt, PendingToolSession, SessionReceipt, SteeringSignal, TextSession,
        ToolContinuation, ToolDecision,
    };
    #[cfg(test)]
    pub(crate) use crate::bridge::claude_agent::{
        ClaudeConfig, ClaudeDriver, ClaudeGrant, DirectoryProposal,
    };
}

pub(crate) mod claude_execution {
    pub(crate) use crate::bridge::claude_agent::execution::{
        ClaudeClaim, ClaudeExecution, runtime_unavailability,
    };
}
pub(crate) mod checkpoint;
pub(crate) mod native_skills;

pub(crate) mod analysis_read;
pub(crate) mod turns;
pub(crate) mod scheduler;
pub(crate) mod events;
pub(crate) mod execution;
pub(crate) mod prompts;
pub(crate) mod round_memory;
pub(crate) mod tools;
pub(crate) mod work;
pub(crate) mod work_claude;

pub(crate) mod round_requests;
mod models;

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    ..Module::new("app.orchestration")
};

pub(crate) mod turn_prompt;
pub(crate) use tools::embedded::{complete as complete_work_tool, execute as execute_work_tool};
pub(crate) use tools::summary::{matches_memory_summary_input, memory_summary_request};

#[cfg(test)]
#[path = "tests/embedded_calls.rs"]
mod embedded_calls;
#[cfg(test)]
#[path = "tests/approval_checks.rs"]
pub(crate) mod approval_checks;
