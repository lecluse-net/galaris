use crate::modules::Module;

pub(crate) mod analysis_read;
mod audio_transport;
pub(crate) mod budget_router;
mod call_read;
pub(crate) mod call_reconciliation;
pub(crate) mod cost;
pub(crate) use call_read::inspection;
pub(crate) use call_read::{CallRead, call_access, dream_receipt_calls, voice_turn_call_counts, voice_turn_calls};
pub(crate) mod call_router;
mod chat_proxy;
pub(crate) use chat_proxy::{file_passages,PassageSearch};
pub(crate) mod codex_accounts;
pub(crate) mod configured_embeddings;
mod configured_models;
pub(crate) mod chat_dictation;
pub(crate) mod chat_speech;
pub(crate) mod contact;
mod context_warning;
mod decision_execution;
pub(crate) use decision_execution::PROFILE_BINDING;
pub(crate) mod decision_router;
mod discovery;
pub(crate) mod document_summary;
pub(crate) mod embedded_anthropic;
pub(crate) mod embedded_limit;
pub(crate) mod embedded_receipts;
mod embedding;
pub(crate) mod embedding_router;
pub(crate) mod event_retention;
#[cfg(test)]
#[path = "tests/support/fixture_catalog.rs"]
pub(crate) mod fixture_catalog;
pub(crate) mod inference_router;
pub(crate) mod model_admission;
mod models;
pub(crate) mod personal_audio;
pub(crate) mod personal_preferences;
pub(crate) mod process;
mod privileges;
pub(crate) mod profile_admin;
pub(crate) mod profile_selection;
mod provider_admin;
mod provider_capacity;
pub(crate) mod provider_catalog;
mod provider_catalog_index;
pub(crate) mod provider_pricing;
pub(crate) mod provider_resources;
pub(crate) mod provider_router;
mod provider_seed;
mod provider_signed;
mod provider_specialized;
mod video_output_migration;
pub(crate) mod rig;
pub(crate) mod run_usage;
pub(crate) mod setup_status;
mod speech_transport;
pub(crate) mod store;
pub(crate) mod trace_retention;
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
    dataset: Some(|context| Box::pin(profile_admin::seed(context.connection))),
    actions: &[
        &provider_catalog_index::PERSONAL_CHATGPT_UNIQUENESS,
        &provider_catalog_index::RENAME_CHATGPT,
        &provider_seed::INITIAL_CONFIGURATION,
        &provider_seed::PROFILE_CODES,
        &video_output_migration::RETIRE,
    ],
    schema_projections: &[(
        provider_catalog_index::PERSONAL_CHATGPT_UNIQUENESS.key,
        crate::core::dbadmin::schema_projection::SchemaProjection::SplitUniqueIndex(
            provider_catalog_index::PERSONAL_INDEXES,
        ),
    )],
    ..Module::new("app.llm")
};
