//! Link formatting for the historical Python Markdown renderer only.
//!
//! The old renderer uses raw RFC 3492 Punycode, not browser IDNA mapping.
//! Editorial URI spelling, readership and the live validator are separate.

use idna::punycode::{decode_to_string, encode_str};
use markdown_it::parser::linkfmt::{LinkFormatter, MDLinkFormatter};
use std::{borrow::Cow, net::Ipv6Addr};

use crate::uri;

#[derive(Debug)]
pub(crate) struct HistoricalFormatter;

impl LinkFormatter for HistoricalFormatter {
    fn validate_link(&self, url: &str) -> Option<()> {
        MDLinkFormatter.validate_link(url.trim())
    }

    fn normalize_link(&self, url: &str) -> String {
        let url = without_empty_http_user(url);
        MDLinkFormatter.normalize_link(&map_domain(&url, DomainFormat::Destination))
    }

    fn normalize_link_text(&self, url: &str) -> String {
        let url = without_empty_http_user(url);
        decode_label(&map_domain(&url, DomainFormat::Label))
    }
}

fn without_empty_http_user(url: &str) -> Cow<'_, str> {
    let Some((scheme, tail)) = url.split_once("://@") else { return Cow::Borrowed(url) };
    if scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http") {
        let host = tail.split(['/', '?', '#']).next().unwrap_or_default();
        if !host.is_empty() && !host.contains('@') {
            return Cow::Owned(format!("{scheme}://{tail}"));
        }
    }
    Cow::Borrowed(url)
}

#[derive(Clone, Copy)]
enum DomainFormat { Destination, Label }

fn map_domain(url: &str, format: DomainFormat) -> Cow<'_, str> {
    let (begin, end) = if let Some((scheme, tail)) = url.split_once(':') {
        if matches!(scheme, "http" | "https") {
            let Some(locator) = tail.strip_prefix("//") else { return Cow::Borrowed(url) };
            let authority = locator.split(['/', '?', '#']).next().unwrap_or_default();
            let host = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
            let (left, right) = if let Some(inner) = host.strip_prefix('[') {
                let Some((inner, _)) = inner.split_once(']') else { return Cow::Borrowed(url) };
                if inner.contains(':') || !ordinary_host(inner) {
                    return Cow::Borrowed(url); // IPv6 brackets are preserved for the encoder.
                }
                (authority.len() - host.len(), inner.len() + 2)
            } else {
                (authority.len() - host.len(), host.split(':').next().unwrap_or_default().len())
            };
            (scheme.len() + 3 + left, scheme.len() + 3 + left + right)
        } else if scheme == "mailto" {
            let address = tail.split(['?', '#']).next().unwrap_or_default();
            let Some((local, domain)) = address.rsplit_once('@') else { return Cow::Borrowed(url) };
            (scheme.len() + 2 + local.len(), scheme.len() + 2 + local.len() + domain.len())
        } else {
            return Cow::Borrowed(url);
        }
    } else if matches!(format, DomainFormat::Label) {
        // An e-mail autolink label arrives without the generated mailto scheme.
        let Some((local, _)) = url.rsplit_once('@') else { return Cow::Borrowed(url) };
        (local.len() + 1, url.len())
    } else {
        return Cow::Borrowed(url);
    };
    let domain = &url[begin..end];
    if domain.is_empty() || domain.bytes().any(|byte| b"%/[]".contains(&byte))
        && !(domain.starts_with('[') && domain.ends_with(']'))
    {
        return Cow::Borrowed(url);
    }
    let bare = domain.strip_prefix('[').and_then(|value| value.strip_suffix(']')).unwrap_or(domain);
    if bare != domain && bare.contains(':') {
        return Cow::Borrowed(url);
    }
    let mut mapped = String::new();
    for (index, label) in bare.split(['.', '\u{3002}', '\u{ff0e}', '\u{ff61}']).enumerate() {
        if index != 0 { mapped.push('.'); }
        match format {
            DomainFormat::Destination if !label.is_ascii() => {
                let Some(label) = encode_str(label) else { return Cow::Borrowed(url) };
                mapped.push_str("xn--");
                mapped.push_str(&label);
            }
            DomainFormat::Label if label.starts_with("xn--") => {
                let Some(label) = decode_to_string(&label[4..].to_ascii_lowercase()) else {
                    return Cow::Borrowed(url);
                };
                mapped.push_str(&label);
            }
            _ => mapped.push_str(label),
        }
    }
    if domain == mapped { Cow::Borrowed(url) } else { Cow::Owned(format!("{}{mapped}{}", &url[..begin], &url[end..])) }
}

fn hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    }
}

fn escape_at(bytes: &[u8], index: usize) -> Option<u8> {
    let [b'%', high, low] = bytes.get(index..index + 3)? else { return None };
    Some(hex(*high)? * 16 + hex(*low)?)
}

fn decode_label(url: &str) -> String {
    const RESERVED: &[u8] = b";/?:@&=+$,#%";
    let bytes = url.as_bytes();
    let mut output = String::with_capacity(url.len());
    let mut decoded = Vec::new();
    let mut offset = 0;
    while let Some(relative) = url[offset..].find('%') {
        let next = offset + relative;
        output.push_str(&url[offset..next]);
        let Some(byte) = escape_at(bytes, next) else {
            output.push('%');
            offset = next + 1;
            continue;
        };
        let mut byte = Some(byte);
        offset = next;
        while let Some(value) = byte {
            if value == 0 || RESERVED.contains(&value) {
                output.push_str(&String::from_utf8_lossy(&decoded));
                decoded.clear();
                // HTML5 drops a NUL in autolink display text. Leave the
                // serialized destination (which still contains %00) intact.
                if value != 0 {
                    use std::fmt::Write as _;
                    write!(output, "%{value:02X}").expect("writing to a String is infallible");
                }
            } else {
                decoded.push(value);
            }
            offset += 3;
            byte = escape_at(bytes, offset);
        }
        output.push_str(&String::from_utf8_lossy(&decoded));
        decoded.clear();
    }
    output.push_str(&url[offset..]);
    output
}

fn ordinary_host(host: &str) -> bool {
    !host.is_empty() && host.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"-._".contains(&byte))
}

fn historical_host_spelling(host: &str) -> bool {
    let bytes = host.as_bytes();
    let mut offset = 0;
    while let Some(&byte) = bytes.get(offset) {
        if byte == b'%' {
            if escape_at(bytes, offset).is_none() { return false; }
            offset += 3;
        } else {
            if !byte.is_ascii_alphanumeric() && !b"-._".contains(&byte) { return false; }
            offset += 1;
        }
    }
    !host.is_empty()
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Anchor { Keep, Invalid, RemoveHref, NeedsLegacy }

/// Historical urllib accepted two empty delimiters that the live browser
/// policy intentionally rejects. There is no user info or remote mail host.
/// Check the ordinary HTTP target separately without rewriting the href.
pub(crate) fn empty_legacy_delimiters(href: &str) -> bool {
    if href.chars().any(|ch| ch <= ' ' || ch == '\\') {
        return false;
    }
    let Some((scheme, tail)) = href.split_once(':') else { return false };
    if scheme.eq_ignore_ascii_case("mailto") {
        return tail.split(['?', '#']).next() == Some("///");
    }
    if !(scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")) {
        return false;
    }
    let Some(target) = tail.strip_prefix("//:@") else { return false };
    uri::link(&format!("{scheme}://{target}")).is_some()
}

pub(crate) fn anchor(href: &str) -> Anchor {
    if href == "document://folders/" || href.chars().any(|ch| ch <= ' ' || ch == '\\') {
        return Anchor::Invalid;
    }
    let Some((scheme, tail)) = href.split_once(':') else { return Anchor::Invalid };
    if empty_legacy_delimiters(href) {
        return Anchor::Keep;
    }
    if scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https") {
        let authority = tail.strip_prefix("//").and_then(|locator| locator.split(['/', '?', '#']).next());
        if let Some(authority) = authority.filter(|authority| !authority.is_empty()) {
            if authority.contains('@') {
                return if authority.starts_with('@') || authority.starts_with(":@") {
                    Anchor::NeedsLegacy
                } else {
                    Anchor::Invalid
                };
            }
            let folded = authority.to_ascii_lowercase();
            if let Some((ipv6, port)) = folded.strip_prefix("%5b").and_then(|value| value.split_once("%5d")) {
                if ipv6.parse::<Ipv6Addr>().is_ok()
                    && (port.is_empty() || port.strip_prefix(':').is_some_and(valid_port_spelling))
                {
                    // urllib accepts the host before the first colon; the
                    // browser sanitizer rejects its percent-encoded brackets.
                    return Anchor::RemoveHref;
                }
                return Anchor::NeedsLegacy;
            }
            let (host, valid_port) = authority.split_once(':')
                .map_or((authority, true), |(host, port)| (host, valid_port_spelling(port)));
            if !valid_port || !historical_host_spelling(host) {
                return Anchor::NeedsLegacy;
            }
            // urllib validates the literal hostname here, without decoding
            // its percent escapes or accessing the port. The browser check
            // can still remove an unsafe/malformed destination, but never
            // rewrites the original spelling or the anchor's display text.
            return if uri::link(href).is_some() { Anchor::Keep } else { Anchor::RemoveHref };
        }
    }
    if uri::link(href).is_some() { Anchor::Keep } else { Anchor::Invalid }
}

fn valid_port_spelling(port: &str) -> bool {
    // Historical urllib did not access the parsed port when validating href.
    // Any other punctuation can stand for an ambiguous authority boundary.
    port.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"-+~.".contains(&byte))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn historical_punycode_preserves_case_and_combining_marks_before_sanitation() {
        assert_eq!(
            HistoricalFormatter.normalize_link("https://pE\u{301}pite.example.test"),
            "https://xn--pEpite-jxd.example.test",
        );
        assert_eq!(
            HistoricalFormatter.normalize_link_text("https://xn--preuve-9ua.example.test"),
            "https://épreuve.example.test",
        );
    }
}
