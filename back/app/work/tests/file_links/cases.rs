#[test]
fn active_file_receipts_survive_more_than_one_hundred_attachments() {
    let mut ledger = json!({});
    let id = Uuid::new_v4();
    for index in 0..105 {
        let uri = format!("file://synthetic-{index}");
        assert_eq!(
            attach(&mut ledger, id, &uri, "Synthetic", "internal"),
            Some(true)
        );
    }
    let files = ledger["resources"].as_array().unwrap();
    assert_eq!(files.len(), 105);
    assert_eq!(files[0]["reference"], "file://synthetic-0");
    assert!(files.iter().all(active));
}
