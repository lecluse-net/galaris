use std::fmt::Write as _;

use unicode_normalization::UnicodeNormalization;
use uuid::Uuid;

const PROTOCOLS: &[&str] = &[
    "about",
    "blob",
    "cid",
    "coap",
    "coaps",
    "dav",
    "dns",
    "ftp",
    "ftps",
    "git",
    "http",
    "https",
    "imap",
    "ipfs",
    "ipns",
    "javascript",
    "ldap",
    "ldaps",
    "magnet",
    "mailto",
    "nfs",
    "nntp",
    "pop",
    "rtmp",
    "rtsp",
    "sftp",
    "smb",
    "smtp",
    "ssh",
    "svn",
    "tel",
    "telnet",
    "urn",
    "ws",
    "wss",
];
const RESERVED: &[&str] = &[
    "agent",
    "connection",
    "conversation",
    "goal",
    "process",
    "round",
    "task",
    "tool",
    "workspace",
    "processus",
];
const CDN_HOSTS: &[&str] = &[
    "cdn.jsdelivr.net",
    "unpkg.com",
    "esm.sh",
    "cdnjs.cloudflare.com",
];

pub(super) fn attachment_reference(value: &str) -> Option<(Uuid, Uuid)> {
    let tail = value.strip_prefix("document://")?;
    let (parent, child) = tail.split_once("/attachments/")?;
    Some((canonical_uuid(parent)?, canonical_uuid(child)?))
}

fn canonical_uuid(value: &str) -> Option<Uuid> {
    let id = Uuid::parse_str(value).ok()?;
    (id.hyphenated().encode_lower(&mut Uuid::encode_buffer()) == value).then_some(id)
}

pub(super) fn valid_script_source(value: &str) -> bool {
    let Some((scheme, rest)) = value.split_once("://") else {
        return false;
    };
    if !scheme.eq_ignore_ascii_case("https") {
        return false;
    }
    let host_port = rest.split(['/', '?', '#']).next().unwrap_or_default();
    // Match the explicit hostname. Do not normalize userinfo, trailing dots,
    // IDNA aliases or percent escapes into a permitted CDN.
    let (host, port) = match host_port.split_once(':') {
        Some((host, port)) => (host, port),
        None => (host_port, ""),
    };
    (port.is_empty() || port.parse::<u16>() == Ok(443))
        && CDN_HOSTS
            .iter()
            .any(|allowed| host.eq_ignore_ascii_case(allowed))
}

pub(super) fn valid_link(value: &str) -> bool {
    if value.is_empty() || value.bytes().any(|byte| byte < 33 || byte == b'\\') {
        return false;
    }
    let Some((scheme, locator)) = value.split_once(':') else {
        return false;
    };
    let lower = scheme.to_ascii_lowercase();
    match lower.as_str() {
        "https" | "http" => {
            let Some(net) = locator.strip_prefix("//") else {
                return false;
            };
            let host = net.split(['/', '?', '#']).next().unwrap_or_default();
            !host.is_empty() && !host.contains('@') && valid_web_host(host)
        }
        "mailto" => {
            !locator.starts_with("//")
                && !locator
                    .split(['?', '#'])
                    .next()
                    .unwrap_or_default()
                    .is_empty()
        }
        _ => valid_resource_uri(value),
    }
}

/// Check a native reference without resolving its provider or granting access.
pub(crate) fn valid_resource_uri(value: &str) -> bool {
    let Some((scheme, locator)) = value.split_once("://") else {
        return false;
    };
    if PROTOCOLS.contains(&scheme) || RESERVED.contains(&scheme) || !valid_scheme(scheme) {
        return false;
    }
    if locator.is_empty() {
        return true;
    }
    match scheme {
        "file" | "memory" => canonical_uuid(locator).is_some(),
        "document" | "data" => document_locator(scheme, locator),
        _ => canonical_locator(locator),
    }
}

fn valid_web_host(host: &str) -> bool {
    if let Some(inner) = host.strip_prefix('[') {
        let Some((addr, _)) = inner.split_once(']') else {
            return false;
        };
        return addr.parse::<std::net::Ipv6Addr>().is_ok()
            || addr.starts_with('v')
                && addr.split_once('.').is_some_and(|(version, rest)| {
                    version.len() > 1
                        && version[1..].bytes().all(|c| c.is_ascii_hexdigit())
                        && !rest.is_empty()
                });
    }
    !host.starts_with(':')
        && !host.contains(['[', ']'])
        && !host.nfkc().any(|ch| matches!(ch, '/' | '?' | '#' | '@'))
}

fn valid_scheme(scheme: &str) -> bool {
    let mut bytes = scheme.bytes();
    bytes.next().is_some_and(|b| b.is_ascii_lowercase())
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"+.-".contains(&b))
}

fn document_locator(scheme: &str, locator: &str) -> bool {
    if scheme == "document" {
        if locator == "folders/" {
            return true;
        }
        if let Some(id) = locator.strip_prefix("folders/") {
            return canonical_uuid(id.strip_suffix('/').unwrap_or(id)).is_some();
        }
    }
    if let Some(parent) = locator.strip_suffix("/attachments/") {
        return canonical_uuid(parent).is_some();
    }
    if let Some((parent, child)) = locator.split_once("/attachments/") {
        return canonical_uuid(parent).is_some() && canonical_uuid(child).is_some();
    }
    canonical_uuid(locator).is_some()
}

fn canonical_locator(locator: &str) -> bool {
    let mut decoded = Vec::with_capacity(locator.len());
    let mut bytes = locator.bytes();
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let Some(high) = bytes.next().and_then(|b| char::from(b).to_digit(16)) else {
                return false;
            };
            let Some(low) = bytes.next().and_then(|b| char::from(b).to_digit(16)) else {
                return false;
            };
            decoded.push(((high << 4) + low) as u8);
        } else {
            decoded.push(byte);
        }
    }
    let decoded = String::from_utf8_lossy(&decoded);
    if decoded.bytes().any(|b| b < 32 || b == 127) {
        return false;
    }
    let trailing = decoded.ends_with('/');
    let mut normalized = String::new();
    for part in decoded.split('/') {
        if part == ".." {
            return false;
        }
        if part.is_empty() || part == "." {
            continue;
        }
        if !normalized.is_empty() {
            normalized.push('/');
        }
        for byte in part.as_bytes() {
            if byte.is_ascii_alphanumeric() || b"!$&'()*+,-.;=@_~:".contains(byte) {
                normalized.push(char::from(*byte));
            } else {
                let _ = write!(normalized, "%{byte:02X}");
            }
        }
    }
    if trailing && !normalized.is_empty() {
        normalized.push('/');
    }
    normalized == locator
}
