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
    if locator.contains(['?', '#']) {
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

pub(in crate::app::file_share) fn rename_name(input: &str) -> Option<String> {
    let name: String = input.trim().nfc().collect();
    if name.is_empty()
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
#[path = "../tests/console_browser/uri/mod.rs"]
mod tests;
