use super::*;
use rig_core::{completion::ToolDefinition, message::ToolName};
use serde_json::json;

#[test]
fn only_a_known_exceeded_window_warns() {
    assert!(ContextWarning::check(None, || panic!("unknown window")).is_none());
    assert!(ContextWarning::check(Some(0), || panic!("unset window")).is_none());
    assert!(ContextWarning::check(Some(-1), || panic!("invalid window")).is_none());
    assert!(ContextWarning::check(Some(128), || 127).is_none());
    assert!(ContextWarning::check(Some(128), || 128).is_none());
    let warning = ContextWarning::check(Some(128), || 129).unwrap();
    assert_eq!(json!(warning), json!({"estimated_input_tokens":129,"context_length":128}));
}

#[test]
fn input_includes_history_schemas_and_tool_results_but_not_binary_payloads() {
    let sample = "工具".repeat(200);
    let schema = json!({"description":sample});
    assert_eq!(tokens(&sample), 400);
    assert_eq!(json_tokens(&schema), tokens(&schema.to_string()));
    let request = CompletionRequest::new("go").preamble("test").messages([Message::user(sample.clone())]);
    let initial = completion(&request);
    assert_eq!(initial, 3 + 3 * 4 + 1 + 1 + 400);
    let responses = request.clone().additional_params(json!({"text":{"format":schema}}));
    assert_eq!(completion(&responses), initial + json_tokens(&schema));
    let request = request.tool(ToolDefinition::new(
        ToolName::new("lookup").unwrap(), "Tool", schema,
    ));
    assert!(completion(&request) > initial + 400);
    let reply = json!({"type":"tool_result","content":[
        {"type":"text","text":sample},
        {"type":"image","source":{"data":"A".repeat(32000)}}
    ]});
    assert_eq!(content(&reply), 400 + 300);
}
