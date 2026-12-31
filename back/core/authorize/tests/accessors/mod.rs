use super::*;

#[test]
fn published_pairs_and_both_clients_use_declared_privileges_in_sorted_order() {
    let generate = |target| {
        render(
            target,
            ["WRITE_SETTING", "READ_SETTING"].into_iter(),
            [("a.setting", ["READ_SETTING", "WRITE_SETTING"])].into_iter(),
        )
        .unwrap()
    };
    let ts = generate("privileges-ts");
    assert!(ts.contains("export const READ_SETTING = 'READ_SETTING'\nexport const WRITE_SETTING = 'WRITE_SETTING'"));
    assert!(ts.contains("  READ_SETTING,\n  WRITE_SETTING,\n"));
    assert!(generate("privileges-py").ends_with(
        "    READ_SETTING = \"READ_SETTING\"\n    WRITE_SETTING = \"WRITE_SETTING\"\n"
    ));
    let policy = generate("parameters-ts");
    let value: serde_json::Value =
        serde_json::from_str(policy.split_once(" = ").unwrap().1).unwrap();
    assert_eq!(
        value,
        serde_json::json!({"a.setting": ["READ_SETTING", "WRITE_SETTING"]})
    );
}

#[test]
fn incomplete_or_unsafe_declarations_cannot_replace_the_generated_files() {
    for codes in [
        vec!["READ"],
        vec!["READ", "WRITE", "READ"],
        vec!["READ", "WRITE", "BAD-NAME"],
    ] {
        assert!(
            render(
                "parameters-ts",
                codes.into_iter(),
                [("setting", ["READ", "WRITE"])].into_iter()
            )
            .is_err()
        );
    }
}
