#[test]
fn confirmation_binds_xml_and_sources() {
    let source = json!({"title":"Synthetic"});
    let digest = update_digest("<workflow/>", Some(&source));
    assert_eq!(digest, update_digest("<workflow/>", Some(&source)));
    assert_ne!(digest, update_digest("<changed/>", Some(&source)));
    assert_ne!(digest, update_digest("<workflow/>", None));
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
