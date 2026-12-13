use crate::{core::dbadmin::schema_projection::SchemaProjection, modules::Module};

/// Local Process management can extend native run access to a launcher's
/// team or all agents. `membership` contains the live actor's active teams.
pub(crate) fn process_administration_sql() -> &'static str {
    include_str!("process_administration.sql")
}

mod administration;
pub(crate) use administration::catalogue::{base_preset_codes, catalogue_preset};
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
pub(crate) mod runtime_authorizations;
mod runtime_permissions;
pub(crate) mod runtime_grants;
pub(crate) use assistant_installation::{
    grant_installation_assistant_connections, installation_assistant_ready,
};
pub(crate) use context_revocation::revoke_contexts_in;
mod conversation_policy_migration;
pub(crate) mod deferred;
mod definition_update;
mod desktop_mcp;
pub(crate) use desktop_mcp::serve_desktop_mcp_expiry;
mod mcp_preview;
mod agent_capabilities;
pub(crate) mod inventory_router;
pub(crate) mod delegated_connections;
pub(crate) mod agent_connections;
pub(crate) mod external_mcp;
mod legacy_service_administration;
mod legacy_service_families;
mod legacy_service_migration;
mod legacy_service_names;
mod legacy_work_policies;
pub(crate) use legacy_service_migration::{administration_transferred, prepare_administration};
pub(crate) use legacy_service_names::move_conversation_policies as move_legacy_conversation_policies;
pub(crate) mod agent_admin_request;
pub(crate) mod management_read;
mod mandatory;
mod models;
mod naming_migration;
pub(crate) mod native_capabilities;
mod parameter_schema;
pub(crate) mod persisted_tool_call;
mod privileges;
mod protocol_catalogue;
pub(crate) mod rest;
pub(crate) mod discovery;
pub(crate) mod service_catalogue;
pub(crate) mod service_detail;
pub(crate) mod service_reads;
pub(crate) mod service_change;
mod global_policy;
mod delegated_definition;
pub(crate) mod setup_status;
pub(crate) mod team_directory;

pub(crate) fn coexist_routes() -> axum::Router<crate::core::http::AppState> {
    administration::coexist_routes()
        .merge(mcp_preview::routes(true))
        .merge(agent_capabilities::routes())
        .merge(inventory_router::routes(true))
        .merge(desktop_mcp::routes())
        .merge(authorization_read_router::coexist::routes())
        .merge(runtime_permissions::routes())
        .merge(runtime_authorizations::coexist_routes())
}

pub(crate) fn routes() -> axum::Router<crate::core::http::AppState> {
    administration::routes()
        .merge(mcp_preview::routes(false))
        .merge(agent_capabilities::routes())
        .merge(inventory_router::routes(false))
        .merge(desktop_mcp::routes())
        .merge(authorization_read_router::routes())
        .merge(runtime_authorizations::routes())
}

/// A scalar query checking the selected Agent's ($1) live Document delegation.
/// The caller still checks Agent access and any source-specific authorization.
pub(crate) fn document_administration_sql() -> &'static str {
    include_str!("document_administration.sql")
}

/// Ordinary agents get the integrated accounts without the installation
/// assistant's tool grants or elevated management scope.
pub(crate) async fn initialize_agent_connections(
    db: &mut sqlx::PgConnection,
    agent_id: i32,
) -> Result<(), crate::core::dbadmin::DbAdminError> {
    ensure_mandatory_connections(db, agent_id).await?;
    let optional: Vec<&str> = assistant_installation::CONNECTIONS
        .iter()
        .copied()
        .filter(|code| !mandatory::CODES.contains(code) && *code != "topic")
        .collect();
    crate::app::connection::runtime::seed_optional_connections(db, agent_id, &optional, &["lab"])
        .await?;
    Ok(())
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
    dataset: Some(|context| {
        Box::pin(legacy_service_migration::synchronize_catalogue(
            context.connection,
        ))
    }),
    ..MODULE
};
