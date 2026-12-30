#[cfg(test)]
#[test]
fn webhook_files_preserve_business_slots_without_leaking_private_bindings() {
    use serde_json::json;

    let mut files = [
        json!({
            "kind":"galaris_file_ref","id":"file-a","uri":"document://synthetic",
            "runtime":"internal","work_id":Uuid::new_v4(),
            "filename":"report.pdf","content_type":"application/pdf","size":12,
            "description":"Report","slot":"attachment",
            "download_url":"https://example.invalid/api/processes/runs/demo/files/file-a",
            "expires_at":"2027-01-02T03:04:05Z"
        }),
        json!({
            "id":"file-b","path":"console://synthetic","filename":"text.txt",
            "content_type":"text/plain","size":null,
            "download_url":"https://example.invalid/api/processes/runs/demo/files/file-b",
            "expires_at":"2027-01-02T03:04:05+00:00"
        }),
    ];
    let wire = serde_json::to_value(project(&files).unwrap()).unwrap();
    assert_eq!(wire[0]["slot"], "attachment");
    assert_eq!(wire[0]["download_url"], files[0]["download_url"]);
    assert_eq!(wire[1]["description"], "");
    for file in wire.as_array().unwrap() {
        for field in ["uri", "path", "runtime", "work_id"] {
            assert!(file.get(field).is_none());
        }
    }
    files[1]["kind"] = json!("unknown");
    assert!(project(&files).is_none());
    files[1]["kind"] = json!("galaris_file_ref");
    files[1].as_object_mut().unwrap().remove("size");
    assert!(project(&files).is_none());
}
