#[test]
fn editor_expectations_apply_nested_defaults_and_discard_extras() {
    let save = |key: &str, variable: Value, output: Value| {
        let input = serde_json::from_value(json!({"variable_value":variable})).unwrap();
        super::validate(key, input, output, &Value::Null).map(|(_, oracle)| oracle)
    };
    let work = |output| save("work_analysis", json!({"selected_work":{}}), output);
    let mut analysis = json!({"verdict":"inconclusive","confidence":0,"summary":"","goal_assessment":"","observed_outcome":"","extra":true});
    let saved = work(analysis.clone()).unwrap();
    assert!(saved.get("extra").is_none());
    for name in [
        "strengths",
        "findings",
        "root_causes",
        "recommendations",
        "missing_evidence",
        "next_questions",
    ] {
        assert_eq!(saved[name], json!([]));
    }
    analysis["root_causes"] = json!([{"cause":"Sample","confidence":0.5,"extra":42}]);
    assert_eq!(
        work(analysis).unwrap()["root_causes"],
        json!([{"cause":"Sample","confidence":0.5,"evidence":[]}])
    );

    let reflect = |output| {
        save(
            "outcome_reflection",
            json!({"terminal_status":"completed"}),
            output,
        )
    };
    assert_eq!(
        reflect(json!({"extra":true})).unwrap(),
        json!({"lessons":[]})
    );
    let mut lesson = json!({"outcome_kind":"mixed","lesson_kind":"observation","situation":"Delay",
        "applicability":"Draft","observed_result":"Partial","confidence":0.5,"extra":true});
    assert!(reflect(json!({"lessons":[lesson]})).is_err());
    lesson["evidence_refs"] = json!(["item-1"]);
    let saved = reflect(json!({"lessons":[lesson]})).unwrap();
    let lesson = &saved["lessons"][0];
    assert_eq!(lesson["recommended_action"], "");
    assert_eq!(lesson["avoid_action"], "");
    assert_eq!(lesson["scope"], "agent");
    assert!(lesson.get("extra").is_none());
}
