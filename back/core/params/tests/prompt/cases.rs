#[test]
fn conditional_prompt_evaluates_only_matching_blocks_and_preserves_literal_text() {
    let source = "A\n{{#if stage:chat}}\nB\n{{#if service:calendar}}\nC\n{{/if}}\n{{/if}}\nD";
    let active = ["calendar".to_owned()];
    assert_eq!(render(source, "chat", &active), "A\nB\nC\nD");
    assert_eq!(render(source, "chat", &[]), "A\nB\nD");
    assert_eq!(render(source, "work", &active), "A\nD");
    for literal in [
        "Inline {{#if tag}} word",
        "{{/if}}",
        "{{#if service:calendar}}",
        "{{#if unknown:case}}\n{{/if}}",
    ] {
        assert_eq!(render(literal, "chat", &[]), literal);
    }
}
