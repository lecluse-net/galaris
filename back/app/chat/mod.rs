use crate::modules::Module;

mod active_agents;
mod context;
mod calls;
pub(crate) use calls::incoming;
#[cfg(test)]
mod room_work;
pub(crate) mod activity_router;
mod conversation_migration;
pub(crate) mod deep_router;
pub(crate) mod desktop_screen;
pub(crate) mod history_router;
mod inbox_router;
mod interaction_router;
#[cfg(test)]
pub(crate) use interaction_router::exercise_decision;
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
mod speech_status;
pub(crate) mod storage_reconciliation;
pub(crate) use speech_status::routes as speech_status_routes;
mod push_service;
mod push_wire;
mod push_worker;

pub(crate) use active_agents::routes as active_agent_routes;
pub(crate) use push_delivery::{install_native_commit_observer, set_native_push_sockets};
pub(crate) use inbox_router::routes as inbox_routes;
pub(crate) use push_router::coexist_routes as push_coexist_routes;
pub(crate) use push_router::routes as push_routes;
pub(crate) use push_worker::Worker as PushWorker;

/// Python relays committed scope notifications to the active Socket.IO sessions.
pub(crate) fn profile_routes() -> axum::Router<crate::core::http::AppState> {
    recipients_router::presentation_routes()
        .merge(activity_router::read_routes())
        .merge(interaction_router::routes())
        .merge(preference_router::profile_routes())
        .merge(room_list_router::list_routes())
        .merge(room_router::routes())
        .merge(active_agent_routes())
}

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
