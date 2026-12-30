#[test]
fn dispatcher_only_exposes_admissible_choices_and_preserves_native_evidence() {
    let input = json!({"pipeline_policy":{"execution_efforts":["standard","high"],"uses_llm_calls":true,"use_planner":true},
        "objective":"Synthetic request","forced_effort":"high","data":{}});
    let Some(DispatchSelection::Infer(choices)) = preview::dispatcher::selection(&input).unwrap()
    else {
        panic!("expected two choices")
    };
    let questions = allowed(&choices).unwrap();
    assert!(questions["dispatch"].allows("EXEC:high"));
    assert!(questions["dispatch"].allows("PLAN:high"));
    assert!(!questions["dispatch"].allows("EXEC:standard"));
    let evidence = json!({"answers":{"dispatch":{"choice":"PLAN:high"},"language":{"choice":"fr"},"organization":{"choice":"tracked"}}});
    let result = native_decision(&choices, evidence.clone()).unwrap();
    assert_eq!(result["route"], "PLAN");
    assert_eq!(result["organization"], "tracked");
    assert_eq!(result["decision_inference"], evidence);
    let result = normalized(&choices, json!({"route":"EXEC","language":"unknown"})).unwrap();
    assert_eq!(result["effort"], "high");
    assert_eq!(result["language"], "en");
}
