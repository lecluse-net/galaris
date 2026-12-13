//! Canonical wire references for the home of the selected Console account.

use std::fmt::Write as _;
use unicode_normalization::UnicodeNormalization;

pub(in crate::app::file_share) fn path(uri: &str) -> Option<String> {
    let (scheme, locator) = uri.trim().split_once("://")?;
    if !scheme.eq_ignore_ascii_case("console") {
        return None;
    }
    relative_path(locator)
}

pub(in crate::app::file_share) fn relative_path(locator: &str) -> Option<String> {
    if locator.len() > 4096 || locator.contains(['?', '#']) {
        return None;
    }
    let raw = locator.trim().replace('\\', "/");
    let bytes = raw.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let b = bytes[index];
        if b == b'%' {
            let digits = std::str::from_utf8(bytes.get(index + 1..index + 3)?).ok()?;
            decoded.push(u8::from_str_radix(digits, 16).ok()?);
            index += 3;
        } else {
            decoded.push(b);
            index += 1;
        }
    }
    let decoded = String::from_utf8(decoded).ok()?;
    if decoded.contains('\\') || decoded.chars().any(char::is_control) {
        return None;
    }
    let segments: Vec<_> = decoded
        .split('/')
        .filter(|part| !matches!(*part, "" | "."))
        .collect();
    if segments.contains(&"..") {
        return None;
    }
    Some(if segments.is_empty() {
        ".".into()
    } else {
        segments.join("/").nfc().collect()
    })
}

pub(in crate::app::file_share) fn encode(name: &str, safe: &[u8]) -> String {
    let mut encoded = String::new();
    for byte in name.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) || safe.contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}

pub(in crate::app::file_share) fn resource(path: &str, directory: bool) -> String {
    if path == "." || path.is_empty() {
        return "console://".into();
    }
    let suffix = if directory { "/" } else { "" };
    format!("console://{}{suffix}", encode(path, b"/!$&'()*+,;=@:"))
}

pub(super) fn rename_name(input: &str) -> Option<String> {
    let name: String = input.trim().nfc().collect();
    if name.is_empty()
        || name.chars().count() > 500
        || matches!(name.as_str(), "." | "..")
        || name.contains(['/', '\\'])
        || name.chars().any(char::is_control)
    {
        None
    } else {
        Some(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn console_uri_decodes_once_and_refuses_parent_or_non_console_paths() {
        assert_eq!(
            path("Console://~/rapports/a%23%3F%20%C3%A9.txt").as_deref(),
            Some("~/rapports/a#? é.txt")
        );
        assert_eq!(
            resource("rapports/a#? é.txt", false),
            "console://rapports/a%23%3F%20%C3%A9.txt"
        );
        assert_eq!(path("console://").as_deref(), Some("."));
        assert_eq!(path("console://f/%252e%252e").as_deref(), Some("f/%2e%2e"));
        for bad in [
            "console://f/%2e%2e",
            "console://f%2F..",
            "console://a%5c..",
            "console://a%00",
            "console://a?b",
            "console://a#b",
            "file://readme",
            "console://bad%xx",
        ] {
            assert!(path(bad).is_none(), "{bad}");
        }
        assert!(rename_name("x/y").is_none());
    }
}
