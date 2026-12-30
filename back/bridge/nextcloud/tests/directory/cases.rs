#[test]
fn talk_unread_counts_are_limited_to_requested_tokens_and_nonnegative() {
    let rooms = serde_json::json!([
        {"token":"one","unreadMessages":4},
        {"token":"two","unreadMessages":" 2 "},
        {"token":"three","unreadMessages":-1},
        {"token":"four","unreadMessages":"invalid"},
        {"token":"other","unreadMessages":99},
    ]);
    let requested = HashSet::from(["one", "two", "three", "four", "missing"]);
    assert_eq!(
        counts(rooms.as_array().unwrap(), &requested),
        HashMap::from([
            ("one".into(), 4),
            ("two".into(), 2),
            ("three".into(), 0),
            ("four".into(), 0)
        ])
    );
}

#[test]
fn talk_directory_combines_exact_and_partial_users_only() {
    let data = serde_json::json!({"exact":{"users":[{"value":{"shareWith":"a"},"label":"A"}]},
        "groups":[{"value":{"shareWith":"group"}}],"users":[{"value":{"shareWith":"b"}}]});
    assert_eq!(
        sharees(&data),
        vec![
            ("a".to_owned(), "A".to_owned()),
            ("b".to_owned(), "b".to_owned())
        ]
    );
}

#[test]
fn talk_uses_the_receiving_folder_even_for_absolute_dav_hrefs() {
    let folder =
        Url::parse("https://cloud.example.invalid/remote.php/dav/files/demo/Talk/").unwrap();
    let xml = |href: &str| {
        format!(
            r#"<d:multistatus xmlns:d="DAV:" xmlns:oc="http://owncloud.org/ns"><d:response><d:href>{href}</d:href><d:propstat><d:prop><oc:fileid>42</oc:fileid></d:prop></d:propstat></d:response></d:multistatus>"#
        )
    };
    let valid = xml("/remote.php/dav/files/demo/Talk/report%20one.pdf");
    assert_eq!(
        talk_item(&folder, valid.as_bytes(), "42"),
        fallback(&folder, "/Talk/report one.pdf")
    );
    assert!(talk_item(&folder, valid.as_bytes(), "41").is_none());
    let nested = "/remote.php/dav/files/demo/Talk/reports/sales%2010%25.txt";
    let large = xml(nested).replace(
        "<d:response>",
        &format!("{}<d:response>", "<d:response/>".repeat(100_001)),
    );
    assert_eq!(
        talk_item(&folder, large.as_bytes(), "42").unwrap().path(),
        nested
    );
    for href in [
        "https://outside.invalid/remote.php/dav/files/demo/Talk/a",
        "/remote.php/dav/files/other/Talk/a",
        "../outside",
        "%2e%2e/outside",
    ] {
        assert!(talk_item(&folder, xml(href).as_bytes(), "42").is_none());
    }
    assert!(fallback(&folder, "/private/document").is_none());
}
