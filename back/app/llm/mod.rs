use crate::modules::Module;

pub(crate) mod api_access;
pub(crate) mod codex_accounts;
mod configured_models;
use galaris_app_llm::definitions;
#[cfg(any(test, galaris_coverage))]
mod catalog;
#[cfg(not(any(test, galaris_coverage)))]
use galaris_app_llm::catalog;
pub(crate) mod discovery;
#[cfg(test)]
#[path = "tests/support/fixture_catalog.rs"]
pub(crate) mod fixture_catalog;
mod models;
pub(crate) mod personal_preferences;
mod privileges;
pub(crate) mod profile_admin;
pub(crate) mod profile_selection;
mod provider_admin;
pub(crate) mod provider_capacity;
pub(crate) mod provider_catalog;
mod provider_catalog_index;
pub(crate) mod provider_pricing;
pub(crate) mod provider_resources;
pub(crate) mod provider_router;
mod provider_seed;
pub(crate) mod provider_signed;
pub(crate) mod provider_specialized;
pub(crate) mod setup_status;
mod video_output_migration;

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
