#[test]
fn only_an_owner_managed_agent_run_accepts_a_null_model() {
    let request = json!({
        "prompt":"synthetic", "agent_id":1, "llm_id":null,
        "execution":{"level":"agent_run"}
    });
    assert!(validate_request(&mut request.clone()).is_err());
    for (domain, claim) in [
        ("work", json!({"claim":{"driver":"openai_messages","model_id":null}})),
        ("conversation", json!({"kind":"deep","driver":"openai_messages","model_id":null})),
    ] {
        let mut authority = InferenceAuthority {
            source_kind: Some(domain.to_owned()),
            origin_claim: Some(claim),
            manual_driver: true,
            ..Default::default()
        };
        assert!(validate_request_model(&mut request.clone(), Some(&authority)).is_ok());
        let mut invalid = request.clone();
        invalid["execution"]["level"] = json!("llm_call");
        assert!(validate_request_model(&mut invalid, Some(&authority)).is_err());
        invalid = request.clone();
        invalid["llm_id"] = json!(2);
        assert!(validate_request_model(&mut invalid, Some(&authority)).is_err());
        invalid.as_object_mut().unwrap().remove("llm_id");
        assert!(validate_request_model(&mut invalid, Some(&authority)).is_err());
        authority.manual_driver = false;
        assert!(validate_request_model(&mut request.clone(), Some(&authority)).is_err());
    }
}

#[test]
fn admission_never_truncates_messenger_grants() {
    let mut authority = InferenceAuthority {
        conversation_input_ids: vec![Uuid::new_v4(), Uuid::new_v4()],
        ..Default::default()
    };
    assert_eq!(admission_proof(&authority).unwrap(), json!(authority));
    authority.conversation_input_ids = (0..2_000).map(|_| Uuid::new_v4()).collect();
    assert_eq!(admission_proof(&authority).unwrap(), json!(authority));
}
