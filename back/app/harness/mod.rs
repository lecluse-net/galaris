use crate::modules::Module;

pub(crate) mod contracts;
pub(crate) mod decision;
pub(crate) mod events;
pub(crate) mod inference;
pub(crate) mod structured_output;
pub(crate) mod claude {
    pub(crate) use crate::bridge::claude_agent::{
        ApprovalReceipt, PendingToolSession, SessionReceipt, SteeringSignal, TextSession,
        ToolContinuation, ToolDecision, ToolExchange, ToolHistoryEntry, tool_history_commitment,
        tool_history_commitment_for,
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

pub(crate) const MODULE: Module = Module::new("app.harness");
