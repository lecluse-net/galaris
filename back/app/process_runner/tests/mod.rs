use super::*;

#[test]
fn runner_requires_dedicated_tls_credentials_and_receipts_bound_to_the_invocation() {
    let token = "x".repeat(32);
    for bad in ["http://runner", "https://user@runner", "https://runner/path",
        "https://runner?query", "https://runner#fragment", "https://runner:0"] {
        assert!(Runner::new(bad, token.clone()).is_none());
    }
    assert!(Runner::new("https://runner", " ".repeat(32)).is_none());
    assert!(Runner::new("https://runner:8443/", token).is_some());
    let id = Uuid::new_v4();
    let mut receipt = json!({"invocation_id":id,"status":"success","stopped":true,"result":{"output":{}}});
    let read = |key| observation(key, receipt.to_string().as_bytes());
    assert!(matches!(read(id), Observation::Stopped(Some(_))));
    assert!(matches!(read(Uuid::new_v4()), Observation::Invalid));
    receipt["stopped"] = json!(false);
    assert!(matches!(observation(id, receipt.to_string().as_bytes()), Observation::Invalid));
}

#[test]
fn prepare_activity_and_service_phases_for_the_supervisor() {
    let program = |phase: &str| Program {
        phase: phase.into(), source: "return amount".into(),
        input: json!({"amount":7,"class":3}), files: vec![], handles: Default::default(), dataset: true,
    };
    let frame: Value = serde_json::from_slice(&encode(program("activity")).unwrap()).unwrap();
    assert!(frame["source"].as_str().unwrap().contains("_galaris_activity(dataset, amount)"));
    assert_eq!(frame["values"]["dataset"]["class"], 3);
    for (phase, result) in [("preprocess", "input"), ("postprocess", "data")] {
        let frame: Value = serde_json::from_slice(&encode(program(phase)).unwrap()).unwrap();
        assert_eq!(frame["phase"], "activity");
        assert!(frame["source"].as_str().unwrap().contains(&format!("output = {result}\n")));
    }
    let mut request = program("activity");
    for i in 0..17 {
        request.handles.insert(i.to_string(), Uuid::nil());
    }
    assert!(encode(request).is_none());
}
