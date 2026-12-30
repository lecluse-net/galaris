#[test]
fn inspection_preserves_tool_results_but_redacts_credentials_in_nested_and_encoded_data() {
    let source = json!({
        "action": "enumerate",
        "total_tokens": 15,
        "values": [{"apiKey": "synthetic-secret", "label": "alpha"}],
        "request": json!({"refresh_token": "must-be-hidden", "page": 3}).to_string(),
        "note": "token=hide-me Authorization: Bearer synthetic-placeholder",
        "raw": "-----BEGIN PRIVATE KEY-----"
    });
    let long_key = "label".repeat(41);
    let list =
        json!([{"outer":{"inner":{(long_key.clone()):"x".repeat(4001),"password":"sensitive"}}}]);
    let full = projected(&json!(vec![list; 51]));
    assert_eq!(full[50][0]["outer"]["inner"][&long_key], "x".repeat(4001));
    assert_eq!(full[50][0]["outer"]["inner"]["password"], "[redacted]");
    let inspected = output(json!(source.to_string()));
    assert_eq!(inspected["total_tokens"], 15);
    assert_eq!(inspected["values"][0]["label"], "alpha");
    assert_eq!(inspected["values"][0]["apiKey"], "[redacted]");
    let nested: Value = serde_json::from_str(inspected["request"].as_str().unwrap()).unwrap();
    assert_eq!(nested["refresh_token"], "[redacted]");
    assert_eq!(nested["page"], 3);
    assert_eq!(inspected["raw"], "[redacted]");
    for private in [
        "hide-me",
        "synthetic-placeholder",
        "must-be-hidden",
        "synthetic-secret",
    ] {
        assert!(!inspected.to_string().contains(private));
    }
}
