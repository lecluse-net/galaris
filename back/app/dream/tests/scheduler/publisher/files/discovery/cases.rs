#[test]
fn dream_directory_identity_preserves_python_escapes_and_retry_cursor() {
    use sha2::{Digest, Sha256};
    let frame = serde_json::json!({"uri":"test://é/🌿","cursor":null,"depth":1});
    let source = r#"[{"cursor": null, "depth": 1, "uri": "test://\u00e9/\ud83c\udf3f"}, 9]"#;
    assert_eq!(identity(&frame, 9), hex::encode(Sha256::digest(source)));
    assert_eq!(
        identity(&serde_json::json!({"_dream_identity":"saved"}), 10),
        "saved"
    );
}
