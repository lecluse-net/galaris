#[test]
fn attachable_resources_require_read_or_document_folder_listing() {
    let mut entry = json!({"uri":"console://examples","capabilities":["info"]});
    assert!(!attachable(&entry));
    entry["capabilities"] = json!(["info", "read", "list"]);
    assert!(attachable(&entry));
    entry["is_collection"] = json!(true);
    assert!(!attachable(&entry));
    entry["uri"] = json!("document://folders/");
    entry["capabilities"] = json!(["list"]);
    assert!(attachable(&entry));
    entry["capabilities"] = json!(["read"]);
    assert!(!attachable(&entry));
}
