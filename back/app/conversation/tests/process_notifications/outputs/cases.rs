#[test]
fn process_outputs_only_unwrap_frozen_typed_envelopes() {
    let prose = flatten(
        &json!({"note":"See file://example","invalid":"file://example","folder":"console://docs/"}),
        false,
    );
    assert!(prose.iter().all(|r| !r.resource));
    let plain = flatten(&json!({"event":{"type":"invoice","value":0}}), false);
    assert!(
        plain
            .iter()
            .any(|r| r.label == "event.type" && r.text == "invoice")
    );
    assert!(
        plain
            .iter()
            .any(|r| r.label == "event.value" && r.text == "0")
    );
    let typed = flatten(
        &json!({"result":{"type":"array","value":[{"type":"File","value":null},{"type":"array","value":[]},{"type":"string","value":""}]}}),
        true,
    );
    assert_eq!(
        typed
            .iter()
            .map(|r| (r.label.as_str(), r.text.as_str()))
            .collect::<Vec<_>>(),
        [
            ("result[1]", "null"),
            ("result[2]", "[]"),
            ("result[3]", "")
        ]
    );
}
