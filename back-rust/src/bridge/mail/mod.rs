use crate::modules::Module;

mod administration;
mod dbadmin;
mod imap;
mod journal;
mod models;
mod privileges;

pub(crate) fn routes() -> axum::Router<crate::core::http::AppState> {
    administration::routes().merge(journal::routes())
}

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    actions: &[&dbadmin::BACKFILL_OUTBOUND_AGENT_SNAPSHOTS],
    ..Module::new("bridge.mail")
};
