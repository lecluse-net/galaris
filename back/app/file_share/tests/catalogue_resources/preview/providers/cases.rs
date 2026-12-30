#[test]
fn indexed_mail_requires_the_requested_part_and_preserves_its_content_type() {
    let message = json!({"subject":"Synthetic","body":"Hi","date":"2026-01-02T03:04:05Z",
        "attachments":[{"filename":"example.txt","part_id":"2","size":12,"media_type":"text/vnd.galaris.mail"}]});
    let (_, info, payload) = mail_descriptor(&message, "body.txt").unwrap();
    assert_eq!(info["modified_at"], "2026-01-02T03:04:05+00:00");
    assert_eq!(info["checksum"], hex::encode(Sha256::digest(b"Hi")));
    assert_eq!(payload.unwrap(), b"Hi");
    let (name, info, payload) = mail_descriptor(&message, "2").unwrap();
    assert_eq!(name, "example.txt");
    assert_eq!(info["media_type"], "text/plain");
    assert!(payload.is_none());
    assert!(mail_descriptor(&message, "3").is_none());
}
