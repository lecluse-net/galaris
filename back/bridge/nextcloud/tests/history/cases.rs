#[test]
fn talk_history_renders_mentions_and_references_without_downloading() {
    use serde_json::json;
    let mut raw = json!({"id":4,"actorId":"author","message":"{mention} {file}","messageParameters":{
      "mention":{"type":"user","name":"Reader"},
      "file":{"type":"file","name":"example.pdf","id":9,"path":"folder/example.pdf","size":"40","mimetype":"application/pdf"}
    }});
    let row = message(&raw).unwrap();
    assert_eq!(row.text, "@Reader example.pdf");
    assert_eq!(row.files[0].kind, "document");
    assert_eq!(row.files[0].size, Some(40));
    assert_eq!(row.files[0].url.as_deref(), Some("folder/example.pdf"));
    let heading = json!({"id":5,"actorId":"sample","message":"## {a}","messageParameters":{
        "a":{"name":"{b}"},"b":{"name":"not substituted"}
    }});
    assert_eq!(message(&heading).unwrap().text, "## {b}");
    let mut params = serde_json::Map::new();
    for i in 0..21 {
        params.insert(
            i.to_string(),
            json!({"type":"file","name":"x".repeat(513),"id":i,"mimetype":"m".repeat(256),
            "path":format!("Talk/{}/x", "a".repeat(2001))}),
        );
    }
    params.insert("long".into(), json!({"name":"y".repeat(1024)}));
    let large = message(
        &json!({"id":6,"actorId":"person","message":"{long}".repeat(16_385),
        "messageParameters":params}),
    )
    .unwrap();
    assert_eq!(large.text.len(), 16_385 * 1024);
    assert_eq!(large.files.len(), 21);
    assert_eq!(large.files[20].name.len(), 513);
    assert_eq!(large.files[20].mime.len(), 256);
    assert!(large.files[20].url.as_ref().unwrap().ends_with("/x"));
    for (field, value) in [
        ("actorType", "bots"),
        ("messageType", "system"),
        ("systemMessage", "joined"),
    ] {
        raw[field] = json!(value);
        assert!(message(&raw).is_none());
        raw[field] = Value::Null;
    }
}
