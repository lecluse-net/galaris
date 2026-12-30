use super::*;

#[test]
fn telegram_text_chunks_preserve_unicode_and_prefer_boundaries() {
    let prefix = "é".repeat(3500);
    let suffix = "🧪".repeat(3000);
    let text = format!("{prefix}\n  {suffix}");
    assert_eq!(chunks(&text).collect::<Vec<_>>(), vec![&prefix, &suffix]);
    let word = "🧪".repeat(4097);
    assert_eq!(
        chunks(&word)
            .map(|part| part.chars().count())
            .collect::<Vec<_>>(),
        vec![4096, 1]
    );
    assert_eq!(
        chunks("message avec espaces ").collect::<Vec<_>>(),
        ["message avec espaces "]
    );
}

#[test]
fn telegram_reply_anchor_requires_same_chat_and_positive_message() {
    let target = Target::from_anchor("-20", "-20:17").unwrap();
    assert_eq!((target.chat_id, target.reply_id), (-20, 17));
    for invalid in ["20:17", "-20:0", "-20:17:42", "17"] {
        assert!(Target::from_anchor("-20", invalid).is_err());
    }
}
