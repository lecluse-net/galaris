#[cfg(test)]
#[test]
fn executor_evidence_cannot_promote_an_invalid_tool_oracle() {
    for mechanism in ["conversation_executor", "voice_executor", "work_executor"] {
        let input =
            || serde_json::from_value(json!({"variable_value":"Check the agenda"})).unwrap();
        let valid = json!({"outcome_checks":{"required_calls":[{"tool":"calendar_list"}],"max_tool_calls":1}});
        assert!(
            validate(mechanism, input(), valid.clone(), &Value::Null).is_ok(),
            "{mechanism}"
        );
        for invalid in [
            json!({"required_calls":[{"tool":""}]}),
            json!({"max_tool_calls":-1}),
            json!({"ordered_calls":"false"}),
        ] {
            assert!(
                validate(
                    mechanism,
                    input(),
                    json!({"outcome_checks":invalid}),
                    &Value::Null
                )
                .is_err()
            );
        }
    }
}
