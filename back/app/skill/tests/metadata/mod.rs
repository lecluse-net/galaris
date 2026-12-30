use super::*;

#[test]
fn long_flat_metadata_and_runtime_preserve_the_policy_and_body() {
    let fields = (0..5_000)
        .map(|id| format!("  property-{id}: entry\n"))
        .collect::<String>();
    let text = format!(
        "---\nname: old-name\ndescription: only a fixture\nmetadata:\n{fields}---\nbody"
    );
    let renamed = rename_markdown(&text, "new-name").unwrap();
    assert!(renamed.contains("property-4999"));
    assert!(renamed.ends_with("\nbody"));
    assert_eq!(
        loading(&format!("#{}\nloading: eager", "x".repeat(4096))),
        Loading::Eager
    );
}

#[test]
fn structured_yaml_remains_data_and_multiline_description_is_preserved() {
    let valid = "\u{feff}---\r\nname: 'Planning Notes'\r\ndescription: >-\r\n  Organize a set of notes.\r\n  Keep each heading.\r\nmetadata: {version: 1}\r\n---\r\n# Notes";
    assert_eq!(
        from_markdown(valid, Some("planning-notes")).unwrap(),
        (
            "planning-notes".into(),
            "Organize a set of notes. Keep each heading.".into()
        )
    );
    assert!(from_markdown(valid, Some("other")).is_err());
    assert!(from_markdown("---\nname: a\ndescription: ['not a scalar']\n---", None).is_err());
    assert!(from_markdown("---\nname: a\ndescription: ok", None).is_err());
}

#[test]
fn runtime_metadata_never_changes_rights_and_has_one_supported_option() {
    assert_eq!(loading("loading: eager"), Loading::Eager);
    for invalid in [
        "",
        "loading: immediate",
        "loading: eager\nallowed: true",
        "[]",
    ] {
        assert_eq!(loading(invalid), Loading::Deferred);
    }
}
