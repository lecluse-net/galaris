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

pub(crate) const MUTABLE: &[&str] = &[
    "append", "copy", "create", "delete", "edit", "info", "list", "move", "rename",
    "read", "search", "write",
];
pub(crate) const NAMED_FILES: &[&str] = &["copy", "info", "list", "read"];

/// The adapter owns the operations supported by this entry. The browser
/// and agent can both intersect them with the operations for its kind.
pub(crate) struct Entry {
    pub capabilities: &'static [&'static str],
    pub path: String,
    pub directory: bool,
    pub size: u64,
    pub modified: Option<String>,
    pub mime: String,
    pub etag: Option<String>,
}
