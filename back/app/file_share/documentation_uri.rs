//! Narrow URI parser for the packaged Documentation projection.
use unicode_normalization::UnicodeNormalization;

use super::console_browser::uri::encode;

const MAX_URI_BYTES: usize = 16 * 1024;
const SCHEME: &str = "galaris";
const COLLECTION: &str = "documentation";
pub(super) const ROOT: &str = "galaris://";
pub(super) const DOCUMENTATION_ROOT: &str = "galaris://documentation/";

pub(super) struct Location {
    pub path: String,
    pub collection: bool,
}

impl Location {
    pub fn collection_uri(&self) -> String {
        if self.path.is_empty() {
            DOCUMENTATION_ROOT.to_owned()
        } else {
            // Collections use the same provider-locator quoting as Python.
            format!(
                "{DOCUMENTATION_ROOT}{}/",
                encode(&self.path, b"/!$&'()*+,-.;=@_:")
            )
        }
    }

    pub fn entry_name(&self) -> &str {
        self.path
            .rsplit('/')
            .next()
            .filter(|name| !name.is_empty())
            .unwrap_or(COLLECTION)
    }
}

pub(super) fn parse(uri: &str) -> Result<Option<Location>, ()> {
    if uri.len() > MAX_URI_BYTES {
        return Err(());
    }
    let (scheme, locator) = uri.trim().split_once("://").ok_or(())?;
    let locator: String = locator.trim().replace('\\', "/").nfc().collect();
    if !scheme.eq_ignore_ascii_case(SCHEME) || locator.contains(['?', '#']) {
        return Err(());
    }
    let decoded = decode(&locator)?;
    let mut segments = decoded.split('/').filter(|part| !matches!(*part, "" | "."));
    match segments.next() {
        None => return Ok(None),
        Some(COLLECTION) => (),
        Some(_) => return Err(()),
    }
    let parts: Vec<_> = segments.collect();
    if parts.contains(&"..") {
        return Err(());
    }
    // An exact corpus-manifest key. Never open a path derived from this value.
    Ok(Some(Location {
        path: parts.join("/"),
        collection: locator.ends_with('/'),
    }))
}

pub(super) fn decode(locator: &str) -> Result<String, ()> {
    let raw = locator.as_bytes();
    let mut decoded = Vec::with_capacity(raw.len());
    let mut position = 0;
    while let Some(&byte) = raw.get(position) {
        if byte == b'%' {
            let digits = raw
                .get(position + 1..position + 3)
                .and_then(|digits| std::str::from_utf8(digits).ok())
                .filter(|digits| digits.bytes().all(|byte| byte.is_ascii_hexdigit()))
                .ok_or(())?;
            decoded.push(u8::from_str_radix(digits, 16).map_err(|_| ())?);
            position += 3;
        } else {
            decoded.push(byte);
            position += 1;
        }
    }
    if decoded.iter().any(u8::is_ascii_control) {
        return Err(());
    }
    let decoded = String::from_utf8(decoded).map_err(|_| ())?;
    Ok(decoded)
}
