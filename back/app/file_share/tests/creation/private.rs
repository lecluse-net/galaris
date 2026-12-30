#[test]
fn private_file_payloads_accept_binary_empty_and_long_content() {
    use serde_json::json;
    let file = |value| decode(&value).unwrap();
    let data = file(
        json!({"name":" raw.bin ", "encoding":"base64", "content":"AP8=", "document_format":"text"}),
    );
    assert_eq!(data.name, "raw.bin");
    assert_eq!(data.bytes, [0, 255]);
    for value in ["".into(), "  ".into(), "a\0b".into(), "é".repeat(1_000_001)] {
        assert_eq!(
            file(json!({"name":"sample.txt","content":value})).bytes,
            value.as_bytes()
        );
    }
    assert!(decode(&json!({"name":"raw.bin","encoding":"base64","content":"?"})).is_err());
}
