#[test]
fn observed_page_preserves_the_original_limit_and_cursor() {
    let args = json!({"pagination":{"limit":10,"offset":20}});
    let args = args.as_object().unwrap();
    let mut page = json!({"items":[], "next_offset":null});
    assert!(page_ids(&page, args).unwrap().is_empty());
    page["next_offset"] = json!(30);
    assert!(page_ids(&page, args).is_err());
    page["items"] = json!(
        (0..10)
            .map(|_| json!({"id":Uuid::new_v4()}))
            .collect::<Vec<_>>()
    );
    assert_eq!(page_ids(&page, args).unwrap().len(), 10);
    page["next_offset"] = json!(10);
    assert!(page_ids(&page, args).is_err());
    page["next_offset"] = Value::Null;
    page["items"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":Uuid::new_v4()}));
    assert!(page_ids(&page, args).is_err());
    assert!(page_ids(&json!({"items":[{}],"next_offset":null}), args).is_err());
}
