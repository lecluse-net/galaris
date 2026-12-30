use super::*;
#[test]
fn speech_chunks_reassemble_visible_unicode_text_without_speaking_scripts() {
    let paragraph = "音声 &amp; élan 😀 ".repeat(1100);
    let html = format!(
        "<h1>Titre</h1><p>{paragraph}</p><script>doNotRead()</script><table><tr><td>Fin</td><td>42</td></tr></table>"
    );
    let expected = format!("Titre\n{}\nFin\n42", "音声 & élan 😀 ".repeat(1100));
    let mut offset = 0;
    let mut entire = String::new();
    loop {
        let (part, next, done) = speech_chunk(&html, offset).unwrap();
        assert!(next > offset);
        assert_eq!(next - offset, part.chars().count());
        assert!(next - offset <= CHUNK);
        entire.push_str(&part);
        offset = next;
        if done {
            break;
        }
    }
    assert_eq!(entire, expected);
    assert_eq!(speech_chunk(&html, offset), Err(InvalidChunk::Offset));
    assert_eq!(
        speech_chunk("<script>not text</script>", 0),
        Err(InvalidChunk::Empty)
    );
}
