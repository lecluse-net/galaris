pub(super) fn decode(encoded: &str) -> Option<String> {
    let mut bytes = encoded.bytes();
    let mut output = Vec::new();
    while let Some(byte) = bytes.next() {
        output.push(if byte == b'%' {
            let high = char::from(bytes.next()?).to_digit(16)?;
            let low = char::from(bytes.next()?).to_digit(16)?;
            (16 * high + low) as u8
        } else {
            byte
        });
    }
    let text = String::from_utf8(output).ok()?;
    (!text.contains('\\')
        && !text.chars().any(char::is_control)
        && !text.split('/').any(|part| matches!(part, "." | "..")))
    .then_some(text)
}
