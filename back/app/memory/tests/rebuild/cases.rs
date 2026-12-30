#[test]
fn memory_rebuild_arguments_never_fall_back_to_a_global_scope() {
    let parse_cmd = |args: &str| {
        parse(
            &args
                .split_whitespace()
                .map(str::to_owned)
                .collect::<Vec<_>>(),
        )
    };
    assert_eq!(
        parse_cmd("rebuild-source-memory --provider=native --recreate"),
        Ok(Command::Sources {
            all: true,
            recreate: true
        })
    );
    let item = Uuid::new_v4();
    assert_eq!(
        parse_cmd(&format!(
            "rebuild-memory-links --without-suggestions --item-id {item}"
        )),
        Ok(Command::Links {
            item: Some(item),
            suggestions: false
        })
    );
    for args in [
        "rebuild-memory-links --item-id",
        "rebuild-memory-links --item-id=123",
        "rebuild-memory-index --recreate",
        "rebuild-source-memory --provider unknown",
        "rebuild-memory-links --all",
    ] {
        assert!(parse_cmd(args).is_err());
    }
}
