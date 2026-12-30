use super::*;

#[test]
fn strips_only_the_leading_deep_directive_and_one_separator() {
    assert_eq!(
        command_argument(" \t@DeeP\r\n  paragraph", "@deep"),
        Some("  paragraph")
    );
    assert_eq!(command_argument("@deep", "@deep"), Some(""));
    assert_eq!(command_argument("Please discuss @deep", "@deep"), None);
    assert_eq!(command_argument("@deeply", "@deep"), None);
}
