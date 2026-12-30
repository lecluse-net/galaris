use super::*;
#[test]
fn supported_file_operations_follow_the_source_descriptor() {
    assert_eq!(
        media_actions(&json!({"name":"sheet.XLSX"})),
        ["describe", "read_document", "thumbnail"]
    );
    assert_eq!(
        media_actions(&json!({"media_type":"audio/ogg"})),
        ["describe"]
    );
    assert_eq!(media_actions(&json!({"name":"mesh.glb"})), ["thumbnail"]);
    assert!(media_actions(&Value::Null).is_empty());
}
