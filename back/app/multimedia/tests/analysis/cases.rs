#[cfg(test)]
#[test]
fn media_inputs_follow_the_selected_tool_across_repeated_calls() {
    let file = json!({"file":"file://synthetic","destination":"file://","minutes":1});
    let image = json!({"file":"file://synthetic","prompt":null});
    let video = json!({"uri":"file://synthetic","subtitles_uri":"file://captions"});
    let audio = json!({"uri":"file://synthetic"});
    for (op, accepted, rejected) in [
        (Read::Transcribe, &file, &image),
        (Read::Audio, &audio, &video),
        (Read::Image, &image, &file),
        (Read::Video, &video, &file),
    ] {
        assert!(op.valid(accepted));
        assert!(!op.valid(rejected));
        assert!(op.valid(accepted));
    }
}
