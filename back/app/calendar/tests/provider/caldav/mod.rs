use super::*;

#[test]
fn utf16_and_identical_duplicates_preserve_the_change_once() {
    let base = Url::parse("https://calendar.example.invalid/dav/main/").unwrap();
    let item = r#"<d:response><d:href>/dav/main/event.ics</d:href><d:propstat><d:prop><d:getetag>"v1"</d:getetag><c:calendar-data>Été</c:calendar-data></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>"#;
    let xml = format!(
        r#"<d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">{item}{item}</d:multistatus>"#
    );
    for little in [true, false] {
        let bytes: Vec<u8> = std::iter::once(0xfeff)
            .chain(xml.encode_utf16())
            .flat_map(|x| {
                if little {
                    x.to_le_bytes()
                } else {
                    x.to_be_bytes()
                }
            })
            .collect();
        let (page, _) = parse_changes(&base, &bytes, true, false).unwrap();
        assert_eq!(page.changes.len(), 1);
        assert_eq!(page.changes[0].content.as_deref(), Some("Été".as_bytes()));
        assert!(parse_changes(&base, &bytes[1..], true, false).is_err());
    }
    let conflict = xml.replacen("v1", "v2", 1);
    assert!(parse_changes(&base, conflict.as_bytes(), true, false).is_err());
}

#[test]
fn complete_and_truncated_snapshots_preserve_explicit_deletions_only() {
    let url = Url::parse("https://calendar.example.invalid/dav/main/").unwrap();
    let content = br#"<d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">
      <d:response><d:href>/dav/main/</d:href><d:status>HTTP/1.1 507 Insufficient Storage</d:status></d:response>
      <d:response><d:href>/dav/main/gone.ics</d:href><d:status>HTTP/1.1 404 Not Found</d:status></d:response>
      <d:response><d:href>/dav/main/new.ics</d:href><d:propstat><d:prop><d:getetag>"v1"</d:getetag><c:calendar-data>synthetic</c:calendar-data></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>
      <d:sync-token>next</d:sync-token></d:multistatus>"#;
    let (changes, truncated) = parse_changes(&url, content, false, false).unwrap();
    assert!(truncated);
    assert_eq!(changes.token.as_deref(), Some("next"));
    assert!(changes.changes[0].deleted);
    assert_eq!(changes.changes[1].etag.as_deref(), Some("\"v1\""));
    assert_eq!(
        changes.changes[1].content.as_deref(),
        Some(b"synthetic".as_slice())
    );
    let invalid = String::from_utf8(content.to_vec())
        .unwrap()
        .replace("404 Not Found", "500 Server Error");
    assert!(matches!(
        parse_changes(&url, invalid.as_bytes(), true, false),
        Err(Error::InvalidResponse)
    ));
}

#[test]
fn neighbors_encoded_separators_and_weak_etags_cannot_target_writes() {
    let url = Url::parse("https://calendar.example.invalid/dav/main/").unwrap();
    for value in [
        "../sibling.ics",
        "nested/event.ics",
        "nested%2fevent.ics",
        "nested%5cevent.ics",
        "nested%252fevent.ics",
        "%252e%252e",
        "nested%25%32%66event.ics",
        "https://different.example.invalid/dav/main/event.ics",
    ] {
        assert!(resource_href(&url, value, false).is_err(), "{value}");
    }
    assert!(resource_href(&url, "meeting%20test.ics", false).is_ok());
    assert!(resource_href(&url, "100%25.ics", false).is_ok());
    assert_eq!(strong_etag("W/\"weak\"").unwrap_err(), Error::Conflict);
    assert_eq!(
        strong_etag("\"first\",\"second\"").unwrap_err(),
        Error::Conflict
    );
    assert!(strong_etag("\"strong\"").is_ok());
}
