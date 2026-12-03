//! Native rules for Galaris BPMN process execution.

pub mod bpmn_convergence;
mod bpmn_linear_compiler;
pub mod document_analysis_migration;
pub mod document_format_action;
pub mod execution_access;
pub mod execution_human;
mod execution_plan;
pub mod execution_projection;
mod execution_python;
mod execution_python_broker;
mod execution_python_mcp;
pub mod execution_run;
pub mod legacy_definition_attestation;
pub mod legacy_definition_storage;
mod legacy_workflow_transition;
mod legacy_document_format;
pub mod remote_python;
pub mod remote_python_activity;
pub mod run_participants;
pub mod technical_retirement;
