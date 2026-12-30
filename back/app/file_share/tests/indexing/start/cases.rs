#[test]
fn traversal_roots_are_canonical_and_do_not_escape_the_provider() {
    assert_eq!(
        canonical_root("My-Share://Archive//été 2026/").unwrap().1,
        "my-share://Archive/%C3%A9t%C3%A9%202026/"
    );
    assert_eq!(canonical_root("cloud://").unwrap().1, "cloud://");
    let long = format!("cloud://{}", "é/".repeat(1500));
    assert_eq!(
        canonical_root(&long).unwrap().1,
        format!("cloud://{}", "%C3%A9/".repeat(1500))
    );
    for invalid in [
        "x://a/%2e%2e/b",
        "x://foo?param",
        "x://x%00",
        "x://a%5c..",
        "x:///..",
        "/local",
    ] {
        assert!(canonical_root(invalid).is_none());
    }
}
