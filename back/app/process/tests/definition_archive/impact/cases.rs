#[test]
fn confirmation_survives_python_to_rust_handoff_with_non_ascii_titles() {
    // Produced independently with json.dumps and hashlib.
    let mut digest = Sha256::new();
    digest.update(legacy(&json!(["child", 3, "archive"])));
    digest.update(legacy(&json!([
        {"code":"parent","title":"Révision 📁","node":"Review","reason":"archived"},
        ["pool"],"activity"
    ])));
    assert_eq!(
        hex::encode(digest.finalize()),
        "85049545bf1c0aeaec31d7a4ab70a8b62829027367404c6ded1464ff47c9da6b"
    );
}

#[test]
fn restoring_an_exclusive_split_can_break_a_previously_guaranteed_output() {
    let output = json!({"name":"result","type":"int","nullable":false});
    let parent = json!({"variables":[output]});
    let node = json!({"outputs":["result"]});
    let previous = json!({"graph":{
        "schema_version":"galaris.bpmn/v2", "variables":[output],
        "nodes":[{"id":"s","kind":"start"},{"id":"p","kind":"parallel"},
            {"id":"a","kind":"end","outputs":["result"]},{"id":"b","kind":"end"}],
        "flows":[{"source":"s","target":"p"},{"source":"p","target":"a"},{"source":"p","target":"b"}]
    }});
    let mut proposed = previous.clone();
    proposed["graph"]["nodes"][1]["kind"] = json!("if");
    assert_eq!(
        reason(&previous, Some(&proposed), &parent, &node).as_deref(),
        Some("conditional_output")
    );
    assert_eq!(reason(&proposed, Some(&previous), &parent, &node), None);
    proposed["graph"]["variables"][0]["type"] = json!("bool");
    assert_eq!(
        reason(&previous, Some(&proposed), &parent, &node).as_deref(),
        Some("Incompatible output variable result")
    );
}
