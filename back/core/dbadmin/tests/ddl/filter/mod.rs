use super::Patterns;

#[test]
fn required_matches_never_select_implicit_dependencies() {
    let strict: Patterns = serde_json::from_str(
        r#"{"require_match":true,"excludes":"protected"}"#,
    )
    .unwrap();
    let legacy: Patterns = serde_json::from_str(r#"{"excludes":"protected"}"#).unwrap();
    assert!(!strict.accepts(&["external"], "schema.table.external", false, true));
    assert!(legacy.accepts(&["external"], "schema.table.external", false, true));

    let strict: Patterns = serde_json::from_str(
        r#"{"require_match":true,"identities":["schema.table.owned","schema.table.protected"],
            "includes":"included","excludes":"protected"}"#,
    )
    .unwrap();
    assert!(strict.accepts(&["owned"], "schema.table.owned", true, false));
    assert!(strict.accepts(&["included"], "schema.table.included", true, false));
    assert!(!strict.accepts(&["protected"], "schema.table.protected", false, true));
}
