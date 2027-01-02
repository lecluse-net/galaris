//! Canonical wire references for the home of the selected Console account.

use std::fmt::Write as _;
use unicode_normalization::UnicodeNormalization;

pub(in crate::app::file_share) use crate::app::console::uri::{path, relative_path};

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
