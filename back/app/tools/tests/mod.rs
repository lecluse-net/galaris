use super::*;

#[test]
fn explicit_connection_policy_precedes_service_and_native_defaults() {
    let tool = Tool { name: "fixture", description: "", default: State::Ask, conversation: false };
    let resolve = |local, global| project(tool.capability(), local, global, 0);
    assert_eq!(resolve(None, None).effective_state, State::Ask);
    assert_eq!(resolve(None, Some(State::Enabled)).effective_state, State::Enabled);
    let local = resolve(Some(State::Disabled), Some(State::Enabled));
    assert_eq!(local.effective_state, State::Disabled);
    assert_eq!(local.policy_source(), "connection");
}
