#[test]
fn explicit_local_references_ignore_off_site_viewer_links() {
    let id = Uuid::new_v4();
    let a = Uuid::new_v4();
    assert_eq!(
        parse(&format!("document://{id}/attachments/{a}")),
        Some((id, Some(a)))
    );
    assert_eq!(
        parse(&format!("/documents?document_id={id}&attachment_id={a}")),
        Some((id, Some(a)))
    );
    assert!(
        parse(&format!(
            "https://example.invalid/documents?document_id={id}"
        ))
        .is_none()
    );
    assert!(parse(&format!("document://{id}?ignore=1")).is_none());
    assert_eq!(
        collect(&format!("<p><a href=\"document://{id}\">source</a></p>")).unwrap(),
        BTreeSet::from([(id, None)])
    );
}
