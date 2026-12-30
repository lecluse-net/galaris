use super::*;

#[test]
fn caption_probe_and_cache_preserve_usable_evidence() {
    assert_eq!(subtitle_format("dialogue.SRT"), Some("srt"));
    assert_eq!(subtitle_format("dialogue.vtt"), Some("webvtt"));
    assert_eq!(subtitle_format("dialogue.txt"), None);
    let mut old = json!({
        "source":"speech_to_text", "status":"partial", "text":"A retained passage",
        "language":"en", "warnings":["Partial transcript"], "truncated":true
    });
    let transcript = cached_transcript(&old.to_string()).unwrap();
    assert!(transcript.truncated);
    assert_eq!(transcript.text, "A retained passage");
    old["source"] = json!("external_subtitles");
    assert!(cached_transcript(&old.to_string()).is_none());
    old["status"] = json!("available");
    old["truncated"] = json!(false);
    assert!(cached_transcript(&old.to_string()).is_some());
    old["text"] = json!("  ");
    assert!(cached_transcript(&old.to_string()).is_none());
}
