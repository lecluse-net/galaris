#[test]
fn executor_evidence_prefers_actual_tools_and_distinguishes_missing_voice_input() {
    let id = Uuid::new_v4();
    let mut snapshot = json!({"messages":[{"role":"input","text":"Check"},{"role":"input","text":"calendar"},{"role":"output","text":"Done"}],
        "round":{"execution_result":{"messages":[{"type":"tool","tool_name":"work_get","tool_arguments":{"work_id":"sample"}}]}},
        "llm_calls":[{"tool_calls":[{"name":"work_submit"}]}]});
    let captured = conversation(&snapshot, false, id).unwrap();
    assert_eq!(
        captured["capture"]["input_data"]["message"],
        "Check\n\ncalendar"
    );
    assert_eq!(captured["capture"]["output"]["action"], "read_status");
    assert_eq!(captured["capture"]["output"]["response"], "Done");
    snapshot["messages"] = json!([]);
    assert!(conversation(&snapshot, false, id).is_err());
    let partial = conversation(&snapshot, true, id).unwrap();
    assert_eq!(partial["capture"]["fidelity"], "partial");
    assert_eq!(partial["capture"]["output"]["action"], "start_work");
}
