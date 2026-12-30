use super::*;
#[test]
fn document_pages_keep_the_lookahead_and_accept_large_numeric_cursors() {
    let ordinary = Page::new(false, 20, Some("7"), "").unwrap().request();
    assert_eq!((ordinary.offset, ordinary.fetch), (7, 21));
    let last = i64::try_from(usize::MAX).unwrap_or(i64::MAX);
    for limit in [i64::MAX as usize, usize::MAX] {
        let page = Page::new(false, limit, Some("18446744073709551616"), "").unwrap();
        assert_eq!(page.request().fetch, last);
        assert_eq!(page.request().offset, last);
    }
    for invalid in ["-1", "18446744073709551616x"] {
        assert!(Page::new(false, 1, Some(invalid), "").is_err());
    }
}

#[test]
fn folders_and_attachment_references_have_distinct_owners() {
    let id = Uuid::from_u128(1);
    let file = Uuid::from_u128(2);
    assert!(
        matches!(parse(&format!("document://folders/{id}/")),Ok((false,Target::Folders(Some(n)))) if n==id)
    );
    assert!(
        matches!(parse(&format!("data://{id}/attachments/{file}")),Ok((true,Target::Attachments(n,Some(f)))) if n==id && f==file)
    );
    for uri in [
        "document:///",
        "data://folders/",
        "document://folders//",
        "data://../attachments/",
        "document://folders/%2e%2e",
    ] {
        assert!(parse(uri).is_err());
    }
    assert!(Page::new(true, 50, Some("1"), "").is_err());
    assert!(Page::new(false, 50, Some(&id.to_string()), "").is_err());
}
