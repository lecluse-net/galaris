use super::*;

#[test]
fn synthetic_source_replays_python_creation_keys() {
    let cases = normalize_cases(json!([
        {"input":{"n":"é"},"simulation_context":{"events":{},"expected_error":null}},
        {"input":{},"files":[{"uri":"test://file"}],"simulation_context":null}
    ]))
    .unwrap();
    assert_eq!(
        synthetic_content(&cases),
        concat!(
            r#"{"synthetic": true, "cases": [{"input": {"n": "\u00e9"}, "expected": null, "files": [], "responses": {}, "simulation_context": {"start_event_id": null}}, "#,
            r#"{"input": {}, "expected": null, "files": [{"uri": "test://file", "description": "", "slot": null}], "responses": {}}]}"#,
        )
    );
}
