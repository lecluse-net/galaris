#[test]
fn work_refusals_preserve_only_applicable_legacy_receipts() {
    let mut binding = Binding {
        agent: 1,
        run: Uuid::nil(),
        service: Some(1),
        connection: Some(1),
        name: caps::FILE_CREATE.name.into(),
        ask: true,
        mail: None,
        skill: None,
        context_hash: None,
        contacts: None,
        management: None,
        documentation: None,
        requester: None,
    };
    assert!(!is_refused(&binding, DIRECTORY_REFUSED));
    let creation = refused(&binding);
    for name in ["file_write", "file_append", "file_edit", "file_copy", "file_rename"] {
        binding.name = name.into();
        assert_eq!(refused(&binding), FILE_REFUSED);
        assert!(is_refused(&binding, DIRECTORY_REFUSED));
        assert!(!is_refused(&binding, creation));
    }
    binding.name = "document_share".into();
    assert_eq!(refused(&binding), conversation_approval::REFUSED);
    assert!(is_refused(&binding, DIRECTORY_REFUSED));
    binding.name = DirectoryRead::Members.name().into();
    assert_eq!(refused(&binding), DIRECTORY_REFUSED);
    assert!(!is_refused(&binding, FILE_REFUSED));
}
