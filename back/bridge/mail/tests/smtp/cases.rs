#[test]
fn smtp_utf8_tracks_the_envelope_and_headers_not_the_body() {
    let sender = "local@example.org";
    let recipients = vec![wire_address("user@école.example").unwrap()];
    assert_eq!(recipients[0], "user@xn--cole-9oa.example");
    let plain = "Subject: test\r\n\r\né\r\n".as_bytes();
    assert_eq!(
        mail_from(sender, &recipients, plain, Features::default()).as_deref(),
        Some("MAIL FROM:<local@example.org>")
    );
    let features = response(
        &mut &b"250-mail.example\r\n250-SMTPUTF8\r\n250 AUTH PLAIN\r\n"[..],
        b"250",
    )
    .unwrap();
    assert!(features.smtp_utf8 && features.plain);
    let international = vec![String::from("élève@example.org")];
    assert!(mail_from(sender, &international, plain, Features::default()).is_none());
    assert_eq!(
        mail_from(sender, &international, plain, features).as_deref(),
        Some("MAIL FROM:<local@example.org> SMTPUTF8")
    );
}
