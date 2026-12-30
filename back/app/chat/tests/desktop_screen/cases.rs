#[test]
fn desktop_source_matches_the_existing_binary_uuid_contract() {
    let key = "a".repeat(43);
    let id = source(37, "synthetic-family", &key);
    assert_eq!(
        id,
        Some(uuid::uuid!("3997fd20-2d00-dc34-7997-ef720739f0cb"))
    );
    assert_ne!(id, source(38, "synthetic-family", &key));
    assert_ne!(id, source(37, "other-family", &key));
    assert_eq!(source(37, "synthetic-family", &key.replace('a', "+")), None);
}
