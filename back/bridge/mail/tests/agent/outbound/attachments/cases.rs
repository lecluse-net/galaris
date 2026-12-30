#[test]
fn attachment_settings_apply_to_decoded_bytes_without_internal_ceilings() {
    let settings = json!({"max_attachment_mb":"26","max_total_attachment_mb":51});
    assert_eq!(
        limit(&settings, "max_attachment_mb", 10).unwrap(),
        26 * 1024 * 1024
    );
    assert_eq!(
        limit(&settings, "max_total_attachment_mb", 20).unwrap(),
        51 * 1024 * 1024
    );
    assert_eq!(
        limit(&Value::Null, "max_attachment_mb", 10).unwrap(),
        10 * 1024 * 1024
    );
}
