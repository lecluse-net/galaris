#[cfg(test)]
#[test]
fn full_transcript_reaches_the_specialist_without_losing_json_escapes() {
    let text = "語\n\"".repeat(50_000);
    let transcript = json!({"status":"available","source":"external_subtitles","text":text});
    let (rendered, cut) = enrich(&"x".repeat(10_001), &transcript);
    assert!(!cut);
    assert!(rendered.ends_with(&json!(text).to_string()));
}
