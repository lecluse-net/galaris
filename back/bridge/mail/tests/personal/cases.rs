#[test]
fn personal_workspace_mail_inheritance_uses_provider_delimiter() {
    assert_eq!(ancestors("A.B.C", Some(".")).len(), 3);
    assert_eq!(ancestors("A.B/C", Some("/"))[1].1, "A.B");
    assert_eq!(ancestors("A/B", None).len(), 1);
}
