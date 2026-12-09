use crate::modules::Module;

mod audio_transport;
mod call_read;
pub(crate) use call_read::{voice_turn_call_counts, voice_turn_calls};
pub(crate) mod call_router;
mod chat_proxy;
mod configured_models;
pub(crate) mod configured_embeddings;
mod decision_execution;
#[cfg(test)]
pub(crate) mod fixture_catalog;
pub(crate) mod decision_router;
pub(crate) mod document_summary;
pub(crate) mod embedded_anthropic;
pub(crate) mod embedded_limit;
pub(crate) mod embedded_receipts;
mod embedding;
pub(crate) mod embedding_router;
pub(crate) mod inference_router;
pub(crate) mod model_admission;
mod models;
pub(crate) mod personal_preferences;
pub(crate) mod personal_audio;
mod privileges;
pub(crate) mod profile_admin;
pub(crate) mod profile_selection;
mod provider_admin;
mod provider_catalog_index;
pub(crate) mod provider_catalog;
pub(crate) mod provider_pricing;
pub(crate) mod provider_resources;
pub(crate) mod provider_router;
mod provider_seed;
mod provider_signed;
mod provider_specialized;
mod speech_transport;
pub(crate) mod setup_status;
pub(crate) mod rig;
pub(crate) mod store;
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
    actions: &[&provider_seed::INITIAL_CONFIGURATION, &provider_seed::PROFILE_CODES],
    ..Module::new("app.llm")
};

pub(crate) const PYTHON_COEXIST_MODULE: Module = Module {
    models: models::PYTHON_COEXIST_MODELS,
    actions: &[
        &provider_catalog_index::PERSONAL_CODEX_UNIQUENESS,
        &provider_seed::INITIAL_CONFIGURATION,
        &provider_seed::PROFILE_CODES,
    ],
    ..MODULE
};
