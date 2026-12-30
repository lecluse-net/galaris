#[test]
fn personal_workspace_carddav_collection_preserves_card_and_rejects_neighbour() {
    let base = Url::parse("https://contacts.example.invalid/book/").unwrap();
    let xml = r#"<d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:carddav"><d:response><d:href>/book/a.vcf</d:href><d:propstat><d:prop><d:getetag>"1"</d:getetag><c:address-data>BEGIN:VCARD
FN:Example
END:VCARD</c:address-data></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>"#;
    let full = "x".repeat(1_048_577);
    let large = xml.replace("FN:Example", &format!("FN:Example\nPHOTO:{full}"));
    let items = parse(&base, large.as_bytes()).unwrap();
    assert!(items[0]["vcard"].as_str().unwrap().contains(&full));
    assert_eq!(items[0]["locator"], "a.vcf");
    assert_eq!(items[0]["etag"], "\"1\"");
    assert!(parse(&base, xml.replace("/book/", "/other/").as_bytes()).is_err());
}
