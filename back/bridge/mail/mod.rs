use crate::modules::Module;

mod administration;
mod admission;
pub(crate) use admission::still_admitted;
mod approval_notifications;
pub(crate) use approval_notifications::serve as serve_approval_notifications;
pub(crate) use administration::test_saved_connection;
pub(crate) mod agent;
pub(crate) mod browser;
mod dbadmin;
mod diagnostic;
pub(crate) use diagnostic::check_connection;
mod imap;
pub(crate) mod indexed;
mod journal;
pub(crate) use journal::answer_approval;
mod models;
mod privileges;
mod smtp;

pub(crate) fn routes() -> axum::Router<crate::core::http::AppState> {
    administration::routes().merge(journal::routes()).merge(admission::routes())
}

pub(crate) fn coexist_routes() -> axum::Router<crate::core::http::AppState> {
    administration::routes().merge(journal::routes())
}

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    actions: &[&dbadmin::BACKFILL_OUTBOUND_AGENT_SNAPSHOTS],
    ..Module::new("bridge.mail")
};
