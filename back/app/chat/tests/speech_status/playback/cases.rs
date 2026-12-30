#[test]
fn chat_speech_keeps_link_labels_but_omits_urls_and_code_blocks() {
    assert_eq!(
        spoken_text(
            "# **Bonjour** 🪻\n> [les jardins](https://example.invalid)\n```\nprivate()\n```\n- `ouverts` __demain__ !"
        ),
        "Bonjour les jardins ouverts demain !"
    );
    assert_eq!(spoken_text("🌺️ ```hidden```"), "");
}
