use super::WEBSOCKET_POLICIES;

#[test]
fn browser_subscriptions_accept_the_initial_session_and_chat_events() {
    use serde_json::json;
    for events in [
        json!(["user_avatar.self"]),
        json!(["llm_call.invalidate"]),
        json!(["user_avatar.changed", "chat.personal_message", "chat.scope_changed",
               "agent_run.event", "document.update", "work.update", "work.create"]),
    ] {
        let subscriptions = WEBSOCKET_POLICIES.subscriptions(&events).unwrap();
        assert_eq!(subscriptions.len(), events.as_array().unwrap().len());
    }
    let unknown = json!(["chat.personal_message", "unknown.event"]);
    assert!(WEBSOCKET_POLICIES.subscriptions(&unknown).is_none());
}
