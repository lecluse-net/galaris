use crate::{core::dbadmin::schema_projection::SchemaProjection, modules::Module};

mod administration;
mod assistant_installation;
pub(crate) mod authorization_read;
pub(crate) mod authorization_read_router;
pub(crate) mod authorization_views;
mod builtin_calendar;
mod builtin_console;
mod builtin_documentation;
pub(crate) mod calendar;
mod catalog_validation;
mod configuration_fields;
mod context_revocation;
pub(crate) use context_revocation::revoke_contexts_in;
pub(crate) use assistant_installation::{
    grant_installation_assistant_connections, installation_assistant_ready,
};
mod conversation_policy_migration;
pub(crate) mod deferred;
mod definition_update;
pub(crate) mod delegated_connections;
mod legacy_service_administration;
mod legacy_service_families;
mod legacy_service_migration;
mod legacy_service_names;
mod legacy_work_policies;
pub(crate) use legacy_service_migration::{administration_transferred, prepare_administration};
pub(crate) use legacy_service_names::move_conversation_policies as move_legacy_conversation_policies;
mod mandatory;
pub(crate) mod management_read;
mod models;
mod naming_migration;
pub(crate) mod native_capabilities;
mod parameter_schema;
pub(crate) mod persisted_tool_call;
mod privileges;
mod protocol_catalogue;
pub(crate) mod service_catalogue;
pub(crate) mod service_detail;
pub(crate) mod setup_status;
pub(crate) mod team_directory;

pub(crate) fn routes() -> axum::Router<crate::core::http::AppState> {
    administration::routes().merge(authorization_read_router::routes())
}

/// A scalar query checking the selected Agent's ($1) live Document delegation.
/// The caller still checks Agent access and any source-specific authorization.
pub(crate) fn document_administration_sql() -> &'static str {
    include_str!("document_administration.sql")
}

/// Provision the complete mandatory account set inside the caller's Agent transaction.
pub(crate) async fn ensure_mandatory_connections(
    db: &mut sqlx::PgConnection,
    agent_id: i32,
) -> Result<(), crate::core::dbadmin::DbAdminError> {
    mandatory::ensure_connections(db, Some(agent_id)).await
}

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    dataset: Some(|context| {
        Box::pin(async move {
            builtin_console::synchronize(context.connection).await?;
            mandatory::synchronize(context.connection).await?;
            service_catalogue::synchronize_definition(context.connection).await?;
            assistant_installation::synchronize_optional_catalogue(context.connection).await
        })
    }),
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

pub(crate) const PYTHON_COEXIST_MODULE: Module = Module {
    dataset: Some(|context| Box::pin(legacy_service_migration::synchronize_catalogue(context.connection))),
    ..MODULE
};
