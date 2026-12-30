#[test]
fn service_skill_creation_binds_exact_path_and_complete_utf8() {
    use serde_json::json;
    let path = "galaris://skill/service-demo/SKILL.md";
    for candidate in [
        "document://",
        "data://",
        "galaris://skill/service-demo//SKILL.md",
        "galaris://skill/service-demo/SKILL.md?x",
        "galaris://skill/service-other/SKILL.md",
    ] {
        assert!(matches!(
            bytes(path, json!({"path":candidate,"content":"abc"})),
            Err(InferenceError::Forbidden)
        ));
    }
    for args in [
        json!({"path":path,"content":"abc","name":"wrong"}),
        json!({"path":path,"content":"abc","document_format":"data"}),
        json!({"path":path,"content":"/w==","encoding":"base64"}),
        json!({"path":path,"content":"[content omitted after execution: 900 characters, sha256=0000000000000000]"}),
    ] {
        assert!(bytes(path, args).is_err());
    }
    let body = "Compétence de démonstration";
    assert_eq!(
        bytes(path, json!({"path":path,"content":body})).unwrap(),
        body.as_bytes()
    );
    assert_eq!(
        bytes(
            path,
            json!({"path":path,"content":STANDARD.encode(body),"encoding":"base64"})
        )
        .unwrap(),
        body.as_bytes()
    );
}
