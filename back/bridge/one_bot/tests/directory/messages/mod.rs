use super::*;

#[test]
fn cq_and_structured_parts_preserve_captions_and_all_usable_files() {
    let parsed = content(&json!(
        "A &#91;CQ:face&#93; &amp; [CQ:reply,id=42][CQ:reply,id=17][CQ:image,file=one&#44;two.png][CQ:other,key=secret]B"
    )).unwrap();
    assert_eq!(parsed.text, "A [CQ:face] & B");
    assert_eq!(parsed.parent.as_deref(), Some("42"));
    assert_eq!(parsed.files[0].id, "one,two.png");
    let body = "a".repeat(100_001);
    let mut parts = vec![
        json!({"type":"text","data":{"text":body}}),
        json!({"type":"image","data":{"file":"file:///not-an-id"}}),
        json!({"type":"unsupported"}),
        Value::Null,
    ];
    parts.extend((0..21).map(|id| json!({"type":"file","data":{"file_id":id}})));
    let parsed = content(&Value::Array(parts)).unwrap();
    assert_eq!(parsed.text, body);
    assert_eq!(parsed.files.len(), 21);
    assert_eq!(
        timestamp(&json!("1700000000")),
        timestamp(&json!(1700000000))
    );
}
