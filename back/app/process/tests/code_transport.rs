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
