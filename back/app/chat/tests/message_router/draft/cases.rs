#[test]
fn large_drafts_preserve_order_and_coalesce_duplicate_keys() {
    let keys: Vec<_> = (0..21).map(|_| Uuid::new_v4()).collect();
    let uris: Vec<_> = (0..21)
        .map(|i| format!("test://{i}/{}", "x".repeat(8193)))
        .collect();
    let mut draft = Content {
        client_message_id: Uuid::new_v4(),
        text: "x".repeat(100_001),
        files: keys
            .iter()
            .chain(keys.iter())
            .map(|key| File {
                key: *key,
                name: "file".to_owned(),
                size: 0,
                mime: "text/plain".to_owned(),
                uploaded: false,
            })
            .collect(),
        resources: uris
            .iter()
            .chain(uris.iter())
            .map(|uri| Resource {
                uri: uri.clone(),
                name: "r".repeat(513),
            })
            .collect(),
        effort: 2,
        topic_id: None,
        reply_to_message_id: None,
    };
    draft.normalize();
    assert_eq!(draft.text.len(), 100_001);
    assert_eq!(draft.files.iter().map(|f| f.key).collect::<Vec<_>>(), keys);
    assert!(draft.resources.iter().map(|r| &r.uri).eq(&uris));

    let mut body = MessageCreate {
        client_message_id: draft.client_message_id,
        text: draft.text,
        draft_file_keys: Some(keys.repeat(2)),
        resource_uris: uris.iter().chain(uris.iter()).cloned().collect(),
        context_text: Some("x".repeat(200_001)),
        ..Default::default()
    };
    body.normalize();
    assert!(body.validate(false).is_ok());
    assert_eq!(body.resource_uris, uris);
    assert_eq!(body.draft_file_keys, Some(keys));
}
