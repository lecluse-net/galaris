//! Validate the spelling of a known editorial reference, not its existence or ACL.

use unicode_normalization::UnicodeNormalization;

const NON_RESOURCE_PROTOCOLS: &str =
    "about blob cid coap coaps dav dns ftp ftps git imap ipfs ipns javascript ldap ldaps magnet nfs nntp pop rtmp rtsp sftp smb smtp ssh svn tel telnet urn ws wss";
const OTHER_RESERVED: &str = "agent connection conversation goal process round task tool workspace processus";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Link {
    Browser,
    Opaque,
}

fn scheme(value: &str) -> bool {
    let mut bytes = value.bytes();
    bytes.next().is_some_and(|c| c.is_ascii_lowercase())
        && bytes.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"+.-".contains(&c))
}

fn uuid(value: &str) -> bool {
    value.len() == 36 && value.bytes().enumerate().all(|(index, ch)| {
        if matches!(index, 8 | 13 | 18 | 23) {
            ch == b'-'
        } else {
            ch.is_ascii_digit() || (b'a'..=b'f').contains(&ch)
        }
    })
}

pub(crate) fn attachment(href: &str) -> bool {
    let Some(value) = href.strip_prefix("document://") else { return false };
    let mut parts = value.split('/');
    matches!((parts.next(), parts.next(), parts.next(), parts.next()),
        (Some(doc), Some("attachments"), Some(file), None) if uuid(doc) && uuid(file))
}

fn document_or_data(locator: &str, protocol: &str) -> bool {
    if locator.is_empty() {
        return true;
    }
    if protocol == "document" {
        if locator == "folders/" {
            return true;
        }
        if let Some(folder) = locator.strip_prefix("folders/") {
            return uuid(folder.strip_suffix('/').unwrap_or(folder));
        }
    }
    let Some((id, rest)) = locator.split_once('/') else { return uuid(locator) };
    uuid(id) && rest.strip_prefix("attachments/").is_some_and(|attachment| {
        attachment.is_empty() || uuid(attachment)
    })
}

/// Compare to Python's decode → quote path without rewriting the opaque value.
/// An encoded slash is not canonical and must never change where a link points.
fn canonical_locator(locator: &str) -> bool {
    if locator.is_empty() {
        return true;
    }
    if locator.starts_with('/') || locator.contains("//") {
        return false;
    }
    let mut decoded = Vec::with_capacity(locator.len());
    let bytes = locator.as_bytes();
    let safe = |ch: u8| ch.is_ascii_alphanumeric() || b"/!$&'()*+,-.;=@_~:".contains(&ch);
    let hex = |ch: u8| match ch {
        b'0'..=b'9' => Some(ch - b'0'),
        b'A'..=b'F' => Some(ch - b'A' + 10),
        _ => None,
    };
    let mut index = 0;
    while let Some(&ch) = bytes.get(index) {
        if safe(ch) {
            decoded.push(ch);
            index += 1;
            continue;
        }
        if ch != b'%' {
            return false;
        }
        let Some((Some(upper), Some(lower))) = bytes.get(index + 1).zip(bytes.get(index + 2))
            .map(|(&upper, &lower)| (hex(upper), hex(lower))) else { return false };
        let value = upper * 16 + lower;
        if safe(value) || value.is_ascii_control() {
            return false;
        }
        decoded.push(value);
        index += 3;
    }
    let Ok(decoded) = std::str::from_utf8(&decoded) else { return false };
    !decoded.split('/').any(|part| matches!(part, "." | ".."))
}

fn browser_authority(locator: &str) -> Option<&str> {
    let authority = locator.split(['/', '?', '#']).next()?;
    (!authority.is_empty() && !authority.contains('@')).then_some(authority)
}

pub(crate) fn script_src(href: &str) -> bool {
    let Ok(url) = url::Url::parse(href) else { return false };
    base_valid(href) && url.scheme() == "https"
        && href.split_once("://").and_then(|(_, suffix)| browser_authority(suffix)).is_some()
        && matches!(url.host_str(), Some("cdn.jsdelivr.net" | "unpkg.com" | "esm.sh" | "cdnjs.cloudflare.com"))
        && url.port().is_none_or(|port| port == 443)
}

fn base_valid(href: &str) -> bool {
    !href.is_empty() && !href.chars().any(|ch| (ch as u32) < 33 || ch == '\\')
}

pub(crate) fn link(href: &str) -> Option<Link> {
    if !base_valid(href) {
        return None;
    }
    let (protocol, suffix) = href.split_once(':')?;
    if protocol.eq_ignore_ascii_case("mailto") {
        let path = suffix.split(['?', '#']).next()?;
        if path.starts_with("//") {
            // Python URL splitting allows an empty authority with a path.
            return path.strip_prefix("///").filter(|rest| !rest.is_empty()).map(|_| Link::Browser);
        }
        return (!path.is_empty()).then_some(Link::Browser);
    }
    let locator = suffix.strip_prefix("//")?;
    if protocol.eq_ignore_ascii_case("http") || protocol.eq_ignore_ascii_case("https") {
        browser_authority(locator)?;
        return url::Url::parse(href).ok().filter(|url| url.has_host()).map(|_| Link::Browser);
    }
    if !scheme(protocol) || NON_RESOURCE_PROTOCOLS.split_ascii_whitespace().any(|name| name == protocol)
        || OTHER_RESERVED.split_ascii_whitespace().any(|name| name == protocol)
        || !href.nfc().eq(href.chars())
    {
        return None;
    }
    let canonical = match protocol {
        "file" | "memory" => locator.is_empty() || uuid(locator),
        "document" | "data" => document_or_data(locator, protocol),
        _ => canonical_locator(locator),
    };
    canonical.then_some(Link::Opaque)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opaque_references_are_validated_without_rewriting() {
        for value in [
            "console://work/retention/evidence.txt", "chat:example", "galaris://agent/7",
            "custom-resource://host/dos%C3%A9%20fixture", "file://",
        ] {
            assert_eq!(link(value).is_some(), value != "chat:example", "{value}");
        }
        for value in [
            "console://root/../x", "console://root/%2E%2E/x", "console://root/a%2Fb",
            "console://root/a?version=1", "console://root//a", "console://root/%ff",
            "console://root/%00", "console://root/a#heading", "Console://root/a",
            "process://run", "workspace://project", "memory://text", "https://@example.test/",
        ] {
            assert!(link(value).is_none(), "{value}");
        }
    }
}
