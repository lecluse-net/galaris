use crate::{core::dbadmin::schema_projection::SchemaProjection, modules::Module};

mod dbadmin;
pub(crate) mod connection;
mod diagnostics;
pub(crate) mod oauth_transport;
pub(crate) use diagnostics::test_saved_connection;
mod dispatch;
pub(crate) mod trigger_event;
mod contact_reference;
pub(crate) mod agenda_source;
pub(crate) use contact_reference::VALIDATE as VALIDATE_CONTACT;
mod event_commands;
mod event_read;
mod event_store;
pub(crate) use event_store::replace_contact_reference;
mod execution_read;
mod feed_commands;
mod feeds;
#[cfg(not(any(test, galaris_coverage)))]
use galaris_app_calendar::ical;
#[cfg(any(test, galaris_coverage))]
mod ical;
mod ical_wire;
mod journal;
mod legacy_task_admissions;
pub(crate) mod mcp;
mod models;
mod privileges;
pub(crate) mod provider;
#[cfg(not(any(test, galaris_coverage)))]
use galaris_app_calendar::provider_codec;
#[cfg(any(test, galaris_coverage))]
mod provider_codec;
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

pub(crate) mod execution_port;

#[cfg(test)]
#[path = "tests/mcp_port.rs"]
pub(crate) mod mcp_port;
