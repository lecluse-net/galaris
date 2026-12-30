#[test]
fn long_messages_fold_without_losing_recipients_references_or_attachment_names() {
    use mail_parser::MimeHeaders;
    let recipients = (0..51)
        .map(|id| format!("test{id}@example.org"))
        .collect::<Vec<_>>();
    let subject = "é".repeat(1001);
    let name = format!("{}.txt", "a".repeat(1000));
    let mut message = Message::parse(
        json!({
            "to":recipients, "subject":subject, "body":"b".repeat(500_001),
            "idempotency_key":"é".repeat(128), "bcc":["hidden@example.org"]
        }),
        "élève@example.org",
    )
    .unwrap();
    let mut references = (0..51)
        .map(|i| format!("<{i}@example.org>"))
        .collect::<Vec<_>>();
    references.push("<evil\r\nBcc: other@example.org>".into());
    message.thread(&json!({"references":references, "message_id":format!("<{}@example.org>", "x".repeat(980))}));
    assert_eq!(message.references.len(), 52);
    message.attachments.push(Attachment {
        name: name.clone(),
        content: vec![1, 2, 3],
        media_type: "application/octet-stream".into(),
    });
    let raw = message.build("<id@example.org>");
    assert!(
        raw.split_inclusive(|c| *c == b'\n')
            .all(|line| line.len() <= 1000)
    );
    let mime = mail_parser::MessageParser::default().parse(&raw).unwrap();
    assert_eq!(mime.subject(), Some(subject.as_str()));
    assert_eq!(mime.to().unwrap().iter().count(), 51);
    assert!(mime.bcc().is_none());
    assert!(mime.body_text(0).unwrap().starts_with(&"b".repeat(500_001)));
    assert_eq!(
        mime.attachment(0).unwrap().attachment_name(),
        Some(name.as_str())
    );
}
