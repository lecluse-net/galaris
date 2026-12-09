use crate::modules::Module;

pub(crate) mod activity_router;
mod conversation_migration;
pub(crate) mod deep_router;
pub(crate) mod history_router;
mod inbox_router;
pub(crate) mod message_router;
pub(crate) mod read_marker_router;
pub(crate) mod realtime;
pub(crate) mod recipients_router;
pub(crate) mod room_list_router;
pub(crate) mod room_router;
mod models;
mod privileges;
mod preference_router;
mod push_delivery;
mod push_router;
mod push_service;
mod push_wire;
mod push_worker;

pub(crate) use push_delivery::{install_native_commit_observer, set_native_push_sockets};
pub(crate) use inbox_router::routes as inbox_routes;
pub(crate) use push_router::routes as push_routes;
pub(crate) use push_worker::Worker as PushWorker;

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    actions: &[&conversation_migration::MERGE_LEGACY_CONVERSATION],
    ..Module::new("app.chat")
};

pub(crate) const PYTHON_COEXIST_MODULE: Module = Module {
    actions: &[&conversation_migration::MERGE_COEXIST_CONVERSATION],
    ..MODULE
};
