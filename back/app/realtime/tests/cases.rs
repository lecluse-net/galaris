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
