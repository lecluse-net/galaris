#[test]
fn mail_search_cursor_requires_same_folder_generation_and_scoped_filters() {
    let a = Query::parse(json!({}), &[]).unwrap();
    let cursor = a.next(71, 10).unwrap();
    let b = Query::parse(json!({"cursor":cursor}), &["inbox".into()]).unwrap();
    assert_eq!(
        b.command(71).unwrap().as_deref(),
        Some("UID SEARCH CHARSET UTF-8 UID 1:9")
    );
    assert!(b.command(72).is_err());
    assert!(!b.contains(10));
    assert!(b.contains(9));
    let subject = "z".repeat(4_097);
    let inverse = Query::parse(
        json!({"has_attachments":false, "subject":subject, "limit":501}),
        &[],
    )
    .unwrap();
    let command = inverse.command(71).unwrap().unwrap();
    assert!(command.contains("NOT (OR HEADER Content-Disposition"));
    assert!(command.contains(&subject));
    assert_eq!(inverse.limit, 501);
    assert!(Query::parse(json!({"has_attachments":"unknown"}), &[]).is_err());
    for args in [
        json!({"mailbox":"Other","cursor":cursor}),
        json!({"subject":"text\r\nUNSEEN"}),
        json!({"mailbox":"Other"}),
    ] {
        assert!(Query::parse(args, &["INBOX".into()]).is_err());
    }
    assert!(Query::parse(json!({"mailbox":"Other","cursor":cursor}), &[]).is_err());
}
