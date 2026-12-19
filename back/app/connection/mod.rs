use crate::{core::dbadmin::schema_projection::SchemaProjection, modules::Module};

mod administration;
pub(crate) mod diagnostics;
mod refresh;
pub(crate) mod resources;
pub(crate) use refresh::CatalogueRefresh;
pub(crate) mod agent_change;
pub(crate) mod calendar_oauth;
pub(crate) mod capabilities;
mod initial_grants;
pub(crate) use initial_grants::grant_initial_connection;
pub(crate) mod delegated_catalogue;
pub(crate) mod management_read;
mod metadata;
pub(crate) use metadata::metadata_routes;
pub(crate) mod mcp_oauth;
pub(crate) mod messenger_account;
mod models;
mod oauth;
pub(crate) mod parameters;
mod policy_router;
mod privileges;
pub(crate) mod runtime;
mod singleton_migration;

/// Messenger resolves remote senders across all accounts of a service, including
/// inactive ones. An ambiguous account cannot establish an agent identity.
pub(crate) async fn messenger_identity_is_agent(
    db: &mut sqlx::PgConnection,
    service: i32,
    parameter: &str,
    sender: &str,
) -> Result<bool, sqlx::Error> {
    let agents = management_read::matching_agent_ids(db, 0, true, service, parameter, sender).await?;
    Ok(agents.first().is_some_and(|id| agents.iter().all(|other| other == id)))
}

/// Called while the Service definition is locked, in the same transaction.
pub(crate) async fn retire_service_auth(
    db: &mut sqlx::PgConnection,
    service: i32,
    names: &[String],
    key: Option<&crate::core::params::crypto::Encryption>,
) -> Result<(), sqlx::Error> {
    let accounts = sqlx::query_scalar::<_, i32>(
        "SELECT o.connection_id FROM public.connection_oauth o
         JOIN public.connections c ON c.id=o.connection_id
         WHERE c.service_id=$1 ORDER BY o.connection_id FOR UPDATE OF o",
    )
    .bind(service)
    .fetch_all(&mut *db)
    .await?;
    for id in accounts {
        calendar_oauth::clear_authorization(db, id, false, key).await?;
    }
    if !names.is_empty() {
        sqlx::query(
            "DELETE FROM public.connection_params p USING public.connections c
             WHERE p.connection_id=c.id AND c.service_id=$1 AND p.param_name=ANY($2)",
        )
        .bind(service)
        .bind(names)
        .execute(db)
        .await?;
    }
    Ok(())
}

/// Service-wide availability only. This does not authorize an individual account.
pub(crate) async fn has_any_active_tool_connection(
    pool: &sqlx::PgPool,
    code: &str,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM public.services s
         JOIN public.connections c ON c.service_id=s.id AND c.active WHERE s.code=$1)",
    )
    .bind(code)
    .fetch_one(pool)
    .await
}

#[cfg(test)]
pub(crate) fn test_routes(app_host: String) -> axum::Router<crate::core::http::AppState> {
    routes().merge(metadata_routes(app_host))
}

pub(crate) fn routes() -> axum::Router<crate::core::http::AppState> {
    administration::routes()
        .merge(resources::routes())
        .merge(diagnostics::routes())
        .merge(refresh::routes())
        .merge(oauth::routes())
        .merge(policy_router::routes())
}
pub(crate) use administration::{
    ConsoleProvision, InitialConsole, clear_legacy_console_editor, edit_console, managed_console,
    provision_console, reserve_initial_console, store_console_private_key,
};

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    actions: &[&singleton_migration::MIGRATE_SINGLETON_UNIQUENESS],
    schema_projections: &[(
        singleton_migration::MIGRATE_SINGLETON_UNIQUENESS.key,
        SchemaProjection::RetireUnique(singleton_migration::LEGACY_UNIQUE),
    )],
    ..Module::new("app.connection")
};
