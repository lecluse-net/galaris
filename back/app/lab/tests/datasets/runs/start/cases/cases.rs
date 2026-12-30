#[test]
fn launch_normalizes_legacy_goal_decisions_and_rejects_empty_topic_titles() {
    let mut goal = json!({
        "input_data":{"variable_value":{"status":"done"}},
        "expected_output":{"action":"PAUSE","reason":"legacy decision"}
    });
    resolve("goal_tracking", &json!({}), &json!({}), &mut goal).unwrap();
    assert_eq!(goal["expected_output"], json!({"action":"CONTINUE"}));
    assert_eq!(goal["resolved_input"]["cycle_result"]["result"], "");
    let mut topic = json!({
        "input_data":{"variable_value":["Hello"]},
        "expected_output":{"topics":["   "]}
    });
    assert!(resolve("topic_classification", &json!({}), &json!({}), &mut topic).is_err());
    topic["expected_output"] = json!({"topics":["  Garden  "]});
    resolve("topic_classification", &json!({}), &json!({}), &mut topic).unwrap();
    assert_eq!(topic["expected_output"], json!({"topics":["Garden"]}));
}
