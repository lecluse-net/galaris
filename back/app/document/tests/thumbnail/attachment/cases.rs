#[test]
fn thumbnail_polling_coalesces_only_same_parent_and_attachment() {
    let doc = Uuid::new_v4();
    let file = Uuid::new_v4();
    let pending = (0..35)
        .map(|_| Pending::reserve(doc, Uuid::new_v4()).unwrap())
        .collect::<Vec<_>>();
    let first = Pending::reserve(doc, file).unwrap();
    assert_eq!(pending.len(), 35);
    assert!(Pending::reserve(doc, file).is_none());
    assert!(Pending::reserve(Uuid::new_v4(), file).is_some());
    drop(first);
    assert!(Pending::reserve(doc, file).is_some());
}
