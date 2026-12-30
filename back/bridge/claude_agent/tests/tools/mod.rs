use super::*;
use crate::app::services::team_directory;

#[test]
fn denied_guarded_proposal_has_no_effect_and_can_be_followed_by_text() {
    use super::super::wire::{ClaudeTrace, requests_unadmitted_tools};
    let mut state = ToolCallbacks::default();
    let allowed: Allowed = DirectoryReads::LIST.into();
    let mut trace = ClaudeTrace::new(Uuid::new_v4(), allowed.clone(), false, true);
    let block = json!({"type":"tool_use","id":"outside","name":"Write","input":{}});
    let frame = json!({"message":{"content":[block]}});
    assert!(requests_unadmitted_tools(&frame, &allowed, false));
    assert!(!requests_unadmitted_tools(&frame, &allowed, true));
    assert!(
        trace
            .partial(&json!({"event":{"type":"content_block_start","index":1,
        "content_block":block}}))
            .unwrap()
            .is_none()
    );
    let hook = json!({"tool_use_id":"outside","input":{
        "hook_event_name":"PreToolUse","tool_name":"Write","tool_use_id":"outside","tool_input":{}
    }});
    let decision = state.pre_tool(&hook, true, allowed);
    assert_eq!(decision["hookSpecificOutput"]["permissionDecision"], "deny");
    let request = json!({"params":{"name":"Write","_meta":{"claudecode/toolUseId":"outside"}}});
    assert!(state.take_call(&request, true).is_none());
    assert_eq!(state.recorded, 0);
    let terminal = json!({"type":"result","subtype":"success","is_error":false,
        "result":"Synthetic explanation of the denied request"});
    assert_eq!(trace.terminal(&terminal).unwrap().text, terminal["result"]);
}

#[test]
fn callbacks_and_proposals_follow_the_run_instead_of_local_counts() {
    let mut state = ToolCallbacks::default();
    for number in 0..257 {
        let id = format!("clé:{number}:{}", "v".repeat(501));
        let hook = json!({"request_id":id, "tool_use_id":id, "input":{
            "hook_event_name":"PreToolUse","tool_name":team_directory::WIRE_NAME,
            "tool_use_id":id,"tool_input":{}
        }});
        assert_eq!(state.reserve_callback_id(&hook).unwrap(), id);
        assert!(state.reserve_callback_id(&hook).is_err());
        assert_eq!(state.pre_tool(&hook, true, DirectoryReads::LIST), json!({}));
        let request = json!({"params":{"name":team_directory::NAME,
            "_meta":{"claudecode/toolUseId":id},"arguments":{}}});
        assert_eq!(state.take_call(&request, true).unwrap().1, id);
        assert!(state.take_call(&request, true).is_none());
    }
    assert!(
        state
            .reserve_callback_id(&json!({"request_id":""}))
            .is_err()
    );
}

#[test]
fn callback_requires_the_exact_observed_tool_arguments_once() {
    let mut state = ToolCallbacks::default();
    let hook = json!({"tool_use_id": "toolu_admitted", "input": {
        "hook_event_name": "PreToolUse", "tool_name": team_directory::WIRE_NAME,
        "tool_use_id": "toolu_admitted", "tool_input": {"search": "Team", "limit": 2},
    }});
    let request = json!({"params": {"name": team_directory::NAME, "arguments": {"limit": 2, "search": "Team"},
        "_meta": {"claudecode/toolUseId": "toolu_admitted"}}});
    let mut history = ToolCallbacks::with_history(["toolu_admitted".to_owned()]);
    assert_ne!(
        history.pre_tool(&hook, true, DirectoryReads::LIST),
        json!({})
    );
    assert!(history.take_call(&request, true).is_none());
    assert!(state.take_call(&request, true).is_none());
    assert_ne!(
        state.pre_tool(&hook, false, DirectoryReads::LIST),
        json!({})
    );
    assert_eq!(state.pre_tool(&hook, true, DirectoryReads::LIST), json!({}));
    let mut changed = request.clone();
    changed["params"]["arguments"]["limit"] = json!(3);
    assert!(state.take_call(&changed, true).is_none());
    changed = request.clone();
    changed["params"]["name"] = json!("team_members");
    assert!(state.take_call(&changed, true).is_none());
    assert!(state.take_call(&request, true).is_some());
    assert!(state.take_call(&request, true).is_none());
}
