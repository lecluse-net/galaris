use crate::{core::dbadmin::schema_projection::SchemaProjection, modules::Module};

mod administration;
pub(crate) mod calendar_oauth;
pub(crate) mod capabilities;
mod initial_grants;
pub(crate) use initial_grants::grant_initial_connection;
pub(crate) mod delegated_catalogue;
mod management_read;
pub(crate) mod messenger_account;
mod models;
pub(crate) mod parameters;
mod policy_router;
mod privileges;
pub(crate) mod runtime;
mod singleton_migration;

pub(crate) fn routes() -> axum::Router<crate::core::http::AppState> {
    administration::routes()
        .merge(calendar_oauth::routes())
        .merge(policy_router::routes())
}
pub(crate) use administration::{
    clear_legacy_console_editor, edit_console, managed_console, provision_console,
    store_console_private_key,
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
