#[cfg(test)]
#[test]
fn attachment_pages_preserve_character_offsets_and_whole_binary_files() {
    let source = "a🌍éZ".as_bytes();
    let read = |offset| page("fixture://room/item", "text/plain", source, true, offset, 2).unwrap();
    assert_eq!(read(1)["content"], "🌍é");
    assert_eq!(read(1)["next_offset"], 3);
    assert_eq!(read(3)["content"], "Z");
    assert_eq!(read(usize::MAX)["start"], 4);
    assert_eq!(
        page("fixture://room/item", "text/plain", &[255], true, 1, 1).unwrap()["content"],
        "/w=="
    );
    let bytes = vec![0; (1 << 20) + 1];
    let binary = page("fixture://room/item", "image/png", &bytes, false, 0, 1).unwrap();
    assert_eq!(
        STANDARD
            .decode(binary["content"].as_str().unwrap())
            .unwrap(),
        bytes
    );
}
