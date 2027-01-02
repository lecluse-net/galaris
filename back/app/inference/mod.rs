//! Model requests, physical calls and their shared journal.
pub(crate) mod rig;
pub(crate) mod provider_wire;
use crate::modules::Module;
pub(crate) mod adapters;
pub(crate) mod round_requests;
pub(crate) mod source_requests;
pub(crate) mod gateway;
mod chat_journal;
pub(crate) mod turns;
pub(crate) mod tool_adapter;
pub(crate) mod preparation;
pub(crate) mod audio_transport;
pub(crate) mod budget_router;
mod call_read;
mod call_realtime;
pub(crate) use call_realtime::EVENTS as CALL_EVENTS;
pub(crate) mod call_reconciliation;
pub(crate) mod contracts;
pub(crate) use galaris_app_inference::cost;
pub(crate) mod decision;
pub(crate) mod direct;
pub(crate) mod facade;
pub(crate) mod media;
mod models;
mod privileges;
pub(crate) mod probe;
pub(crate) mod structured_output;
pub(crate) mod submission;
pub(crate) mod subscription;
pub(crate) mod transport;
pub(crate) use call_read::{agent_data_usages, inspection};
pub(crate) use call_read::{
    CallRead, dream_receipt_calls, voice_turn_call_counts, voice_turn_calls,
};
pub(crate) mod call_router;
pub(crate) mod chat_proxy;
pub(crate) use chat_proxy::{PassageSearch, file_passages};
pub(crate) mod chat_dictation;
pub(crate) mod chat_speech;
pub(crate) mod configured_embeddings;
pub(crate) mod contact;
pub(crate) mod context_warning;
mod decision_execution;
pub(crate) use decision_execution::PROFILE_BINDING;
pub(crate) mod decision_router;
pub(crate) mod document_summary;
pub(crate) mod embedded_anthropic;
pub(crate) mod embedded_limit;
pub(crate) mod embedded_requests;
pub(crate) mod embedded_receipts;
pub(crate) mod embedding;
pub(crate) mod embedding_router;
pub(crate) mod event_retention;
pub(crate) mod inference_router;
pub(crate) mod model_admission;
pub(crate) mod personal_audio;
pub(crate) mod process;
pub(crate) mod run_usage;
pub(crate) mod speech_transport;
pub(crate) mod store;
pub(crate) mod trace_retention;
pub(crate) mod work_calls;
pub(crate) mod worker;

/// Select the raw stored source version for an exact retained analysis. The
/// caller must still check provider access and the current source version.
///
/// The lateral SQL reads `part.value` and binds the authorized Agent as `$1`.
pub(crate) fn document_evidence_identity_sql() -> &'static str {
    include_str!("document_evidence_identity.sql")
}

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    ..Module::new("app.inference")
};

#[cfg(test)]
#[path = "tests/provider_transport.rs"]
mod provider_transport;
#[cfg(test)]
#[path = "tests/signed_provider.rs"]
mod signed_provider;

pub(crate) const TOOL_INVENTORY: &str = include_str!("tools.json");
