#[test]
fn descriptor_version_ignores_display_names_but_tracks_changes() {
    let mut value = json!({"name":"Before","etag":"v1","size":12,"media_type":"text/plain","is_collection":false});
    let before = version(&value);
    value["name"] = json!("After");
    assert_eq!(version(&value), before);
    value["etag"] = json!("v2");
    assert_ne!(version(&value), before);
}
