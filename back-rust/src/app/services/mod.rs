use crate::{core::dbadmin::schema_projection::SchemaProjection, modules::Module};

pub(crate) mod authorization_read;
pub(crate) mod authorization_read_router;
mod conversation_policy_migration;
mod models;
mod naming_migration;
mod privileges;
pub(crate) mod team_directory;

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    actions: &[
        &naming_migration::RENAME_DOMAIN,
        &conversation_policy_migration::RETIRE_CONVERSATION_FLAG,
    ],
    schema_projections: &[(
        naming_migration::RENAME_DOMAIN.key,
        SchemaProjection::RenameAliases(naming_migration::ALIASES),
    )],
    ..Module::new("app.services")
};
