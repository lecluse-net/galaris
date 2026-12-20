//! Compose resource-owned authorization policies for the shared transport.
use crate::core::websocket::Registry;

mod llm_call;
pub(crate) use llm_call::notify_llm_call;

pub(crate) static POLICIES: Registry = Registry {
    rooms: &[
        super::chat::realtime::ROOM,
        super::document::realtime::ROOM,
        super::dream::ROOM,
        super::work::realtime::ROOM,
    ],
    events: &[
        super::connection::resources::MAIL_EVENTS,
        super::chat::realtime::EVENTS,
        super::document::realtime::EVENTS,
        super::dream::events::EVENTS,
        super::goal::EVENTS,
        super::project::EVENTS,
        super::memory::realtime::EVENTS,
        super::process::realtime::EVENTS,
        super::voice::history_notice::EVENTS,
        super::work::realtime::EVENTS,
        llm_call::EVENTS,
    ],
    // Accept the existing client's full subscription vocabulary. No subject
    // without an installed policy can deliver a resource notice.
    other_subjects: &[
        "goal_settings",
        "goal_runtime",
        "user_avatar",
    ],
    // Keep the PostgreSQL names consumed by the coexistence scheduler.
    notification_subjects: &[("task", "work")],
};

#[test]
fn browser_subscriptions_accept_the_initial_session_and_chat_events() {
    use serde_json::json;
    for events in [
        json!(["user_avatar.self"]),
        json!(["user_avatar.changed", "chat.personal_message", "chat.scope_changed",
               "agent_run.event", "document.update", "work.update", "work.create"]),
    ] {
        assert_eq!(POLICIES.subscriptions(&events).unwrap().len(), events.as_array().unwrap().len());
    }
    assert!(POLICIES.subscriptions(&json!(["chat.personal_message", "unknown.event"])).is_none());
}
