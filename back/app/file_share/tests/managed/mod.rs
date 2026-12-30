use super::*;
#[test]
fn managed_references_do_not_accept_paths_or_uri_extensions() {
    let id = Uuid::new_v4();
    assert_eq!(file_id(&format!("file://{id}")), Some(id));
    for uri in [
        "file://".to_owned(),
        format!("file:///{}", id),
        format!("file://{id}?x=true"),
        format!("file://{id}#fragment"),
        format!("https://example.invalid/{id}"),
    ] {
        assert!(file_id(&uri).is_none());
    }
}
