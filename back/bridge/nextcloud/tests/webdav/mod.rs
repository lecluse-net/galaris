use super::*;
#[test]
fn listing_rejects_duplicate_outside_and_descendant_paths() {
    let base = Url::parse("https://synthetic.invalid/files/user").unwrap();
    let folder = base.join("/files/user/project").unwrap();
    let row = |path: &str| {
        format!(
            r#"<d:response><d:href>{path}</d:href><d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>"#
        )
    };
    let list = |path: &str| {
        let xml = format!(
            r#"<d:multistatus xmlns:d="DAV:">{}{}</d:multistatus>"#,
            row(folder.path()),
            row(path)
        );
        entries(&base, &folder, xml.as_bytes(), true)
    };
    assert_eq!(
        list("/files/user/project/f%20x").unwrap()[0].path,
        "project/f x"
    );
    for bad in [
        "/files/user/project",
        "/files/other/project/a",
        "/files/user/project/a/b",
        "/files/user/project/%2e%2e",
    ] {
        assert!(list(bad).is_none());
    }
}
