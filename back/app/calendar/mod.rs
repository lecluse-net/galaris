use crate::{core::dbadmin::schema_projection::SchemaProjection, modules::Module};

mod dbadmin;
pub(crate) mod connection;
mod diagnostics;
pub(crate) mod oauth_transport;
pub(crate) use diagnostics::test_saved_connection;
mod dispatch;
pub(crate) mod trigger_event;
mod event_commands;
mod event_read;
mod event_store;
pub(crate) use event_store::replace_contact_reference;
mod execution_read;
mod feed_commands;
mod feeds;
mod ical;
mod ical_wire;
mod journal;
mod legacy_task_admissions;
pub(crate) mod mcp;
mod models;
mod privileges;
pub(crate) mod provider_codec;
pub(crate) mod resources;
pub(crate) use resources::browse_files;
mod router;
mod sync;

pub(crate) fn routes() -> axum::Router<crate::core::http::AppState> {
    router::routes()
}
pub(crate) use dispatch::serve as serve_dispatch;
pub(crate) use sync::{authorization_changed, serve as serve_sync};

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    actions: &[&dbadmin::MIGRATE_CALENDAR_031],
    schema_projections: &[(
        dbadmin::MIGRATE_CALENDAR_031.key,
        SchemaProjection::ArchiveLegacy(dbadmin::ARCHIVE_PREVIEW),
    )],
    ..Module::new("app.calendar")
};

pub(crate) mod tools;
pub(crate) const TOOL_INVENTORY: &str = include_str!("tools.json");

pub(crate) mod access;
