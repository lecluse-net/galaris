//! The historical Mail identity contract: EmailStr without DNS, then
//! Unicode casefold. Invalid addresses must not become contact identities.

use idna::punycode::{decode_to_string, encode_str};
use unicode_normalization::{UnicodeNormalization, is_nfc};

use crate::contact_casefold::casefold;

const PROFILE: &[u8] = include_bytes!("contact_email_profile.dat");
const SAFE: u16 = 1;
const MARK: u16 = 2;
const WORD: u16 = 4;
const DOMAIN_INPUT: u16 = 8;
const PVALID: u16 = 16;
const GREEK: u16 = 32;
const HEBREW: u16 = 64;
const JAPANESE: u16 = 128;
const MAX_ADDRESS_BYTES: usize = 254;

fn word(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().expect("generated Mail profile word"))
}

fn classes_end() -> usize { 16 + word(PROFILE, 8) as usize }

fn floor(entries: &[u8], stride: usize, code: char) -> usize {
    let (mut first, mut end) = (0, entries.len() / stride);
    while first + 1 < end {
        let middle = (first + end) / 2;
        if word(entries, middle * stride) <= u32::from(code) {
            first = middle;
        } else {
            end = middle;
        }
    }
    first * stride
}

fn properties(code: char) -> u16 {
    let entries = &PROFILE[16..classes_end()];
    let offset = floor(entries, 6, code) + 4;
    u16::from_le_bytes(entries[offset..offset + 2].try_into().expect("generated Mail profile flags"))
}

pub(crate) fn historical_printable(ch: char) -> bool {
    ch == ' ' || properties(ch) & SAFE != 0
}

fn space(ch: char) -> bool { ch.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&ch) }

fn atext(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '\u{60}' || "_!#$%&'*+-/=?^{}|~".contains(ch)
}

fn display_character(ch: char) -> bool {
    properties(ch) & WORD != 0 || atext(ch) || ch == '.'
}

fn envelope(value: &str) -> Option<&str> {
    if let Some((display, address)) = value.strip_suffix('>').and_then(|value| value.rsplit_once('<')) {
        let display = display.trim_matches(space);
        let quoted = display.strip_prefix('"').and_then(|display| display.strip_suffix('"'))
            .is_some_and(|inside| !inside.is_empty());
        if !quoted && !display.chars().all(|ch| space(ch) || display_character(ch)) {
            return None;
        }
        return Some(address.trim_matches(space));
    }
    Some(value)
}

fn safe_characters(value: &str) -> bool {
    value.chars().enumerate().all(|(index, ch)| {
        let flags = properties(ch);
        flags & SAFE != 0 && (index != 0 || flags & MARK == 0)
    })
}

fn local_part(local: &str) -> bool {
    let atoms = local.split('.').all(|atom| !atom.is_empty() && atom.chars().all(|ch| !ch.is_ascii() || atext(ch)));
    atoms && safe_characters(local)
}

fn map_domain(raw: &str) -> Option<String> {
    if raw.is_empty() || !safe_characters(raw)
        || !raw.chars().all(|ch| properties(ch) & DOMAIN_INPUT != 0 && hostname_char(ch))
    {
        return None;
    }
    let start = classes_end();
    let end = start + word(PROFILE, 12) as usize;
    let entries = &PROFILE[start..end];
    let pool = &PROFILE[end..];
    let mut mapped = String::with_capacity(raw.len());
    for ch in raw.chars() {
        let descriptor = word(entries, floor(entries, 8, ch) + 4);
        match descriptor {
            u32::MAX => mapped.push(ch),
            0xffff_fffe => return None,
            replacement => {
                let offset = (replacement >> 8) as usize;
                let length = (replacement & 0xff) as usize;
                mapped.push_str(std::str::from_utf8(&pool[offset..offset + length])
                    .expect("generated Mail profile substitution"));
            }
        }
    }
    Some(mapped.nfc().collect())
}

fn hostname_char(ch: char) -> bool { !ch.is_ascii() || ch.is_ascii_alphanumeric() || matches!(ch, '-' | '.') }

fn valid_bidi(label: &[char]) -> bool {
    const L: u16 = 1;
    const R: u16 = 2;
    const AL: u16 = 3;
    const AN: u16 = 4;
    const EN: u16 = 5;
    const NSM: u16 = 11;
    let categories: Vec<_> = label.iter().map(|ch| properties(*ch) >> 8).collect();
    if categories.contains(&0) { return false; }
    if !categories.iter().any(|value| matches!(*value, R | AL | AN)) { return true; }
    let Some(last) = categories.iter().rev().copied().find(|value| *value != NSM) else { return false; };
    match categories[0] {
        R | AL => matches!(last, R | AL | AN | EN) && !categories.contains(&L)
            && !(categories.contains(&AN) && categories.contains(&EN)),
        L => matches!(last, L | EN) && !categories.iter().any(|value| matches!(*value, R | AL | AN)),
        _ => false,
    }
}

fn contextual(label: &[char], index: usize, ch: char) -> bool {
    let previous = index.checked_sub(1).map(|pos| label[pos]);
    let next = label.get(index + 1).copied();
    match ch {
        '·' => previous == Some('l') && next == Some('l'),
        '\u{375}' => next.is_some_and(|ch| properties(ch) & GREEK != 0),
        '\u{5f3}' | '\u{5f4}' => previous.is_some_and(|ch| properties(ch) & HEBREW != 0),
        '・' => label.iter().any(|ch| *ch != '・' && properties(*ch) & JAPANESE != 0),
        '\u{660}'..='\u{669}' => !label.iter().any(|ch| matches!(ch, '\u{6f0}'..='\u{6f9}')),
        '\u{6f0}'..='\u{6f9}' => !label.iter().any(|ch| matches!(ch, '\u{660}'..='\u{669}')),
        // The historic EmailStr profile rejects Unicode format characters
        // both before mapping and after decoding an ASCII IDNA label.
        _ => false,
    }
}

fn label(label: &str) -> Option<(String, String)> {
    let decoded = if let Some(encoded) = label.strip_prefix("xn--") {
        if encoded.is_empty() || encoded.ends_with('-') || label.len() > 63 { return None; }
        let decoded = decode_to_string(encoded)?;
        if decoded.is_ascii() || encode_str(&decoded).as_deref() != Some(encoded) { return None; }
        decoded
    } else {
        label.into()
    };
    if decoded.is_empty() || decoded.starts_with('-') || decoded.ends_with('-') || !is_nfc(&decoded)
        || !safe_characters(&decoded)
    {
        return None;
    }
    let chars: Vec<_> = decoded.chars().collect();
    if chars.get(2..4) == Some(&['-', '-'])
        || !chars.iter().enumerate().all(|(index, ch)| {
            properties(*ch) & PVALID != 0 || contextual(&chars, index, *ch)
        })
        || !valid_bidi(&chars)
    {
        return None;
    }
    let encoded = if decoded.is_ascii() { decoded.clone() } else { format!("xn--{}", encode_str(&decoded)?) };
    (encoded.len() <= 63).then_some((decoded, encoded))
}

/// This is the historical roster key, not an SMTP recipient. Preserve the
/// source spelling separately when locating a journal entry.
pub fn canonicalize(value: &str) -> Option<String> {
    if value.contains(['\r', '\n']) || value.chars().count() > 2048 { return None; }
    let address = envelope(value.trim_matches(space))?;
    if address.len() > MAX_ADDRESS_BYTES { return None; }
    let (local, domain) = address.split_once('@')?;
    if !local_part(local) { return None; }
    let local: String = local.nfc().collect();
    if !local_part(&local) { return None; }
    let mapped = map_domain(domain)?;
    if !mapped.contains('.') || !mapped.chars().all(hostname_char) { return None; }
    let (mut unicode, mut ascii) = (String::new(), String::new());
    for part in mapped.split('.') {
        let (decoded, encoded) = label(part)?;
        if !ascii.is_empty() {
            unicode.push('.');
            ascii.push('.');
        }
        unicode.push_str(&decoded);
        ascii.push_str(&encoded);
    }
    let last = ascii.rsplit('.').next()?;
    if !last.as_bytes().last().is_some_and(u8::is_ascii_alphabetic)
        || matches!(last, "arpa" | "invalid" | "local" | "localhost" | "onion" | "test")
        || local.len() + 1 + unicode.len().max(ascii.len()) > MAX_ADDRESS_BYTES
    {
        return None;
    }
    Some(casefold(&format!("{local}@{unicode}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_mail_keeps_the_historical_roster_key() {
        assert_eq!(&PROFILE[..8], b"GMAIL01\0");
        for (value, expected) in [
            ("  MiX+Tag@Example.ORG ", "mix+tag@example.org"),
            ("\"Synthetic Display\" < MiX+Tag@Example.ORG >", "mix+tag@example.org"),
            ("Élodie 📨 <u@example.org>", ""),
            ("<a@x.1a>", "a@x.1a"),
            ("Élodie <Straße@xn--bcher-kva.example.org>", "strasse@bücher.example.org"),
            ("strasse@bücher。EXAMPLE.ORG", "strasse@bücher.example.org"),
            ("Cafe\u{301}@example.org", "café@example.org"),
            ("δοκιμή@παράδειγμα.δοκιμή", "δοκιμή@παράδειγμα.δοκιμή"),
            ("test@l·l.example.org", "test@l·l.example.org"),
            ("test@a·b.example.org", ""),
            ("test@猫・犬.example.org", "test@猫・犬.example.org"),
            ("test@a・b.example.org", ""),
            ("🧪@example.org", "🧪@example.org"),
            ("test@🧪.example.org", ""),
            ("test@xn---bbk.example.org", ""),
            ("a@x.a1", ""), ("a@x.test", ""), ("a@x.onion", ""), ("a@localhost", ""),
            ("a..b@example.org", ""), ("a@ab--x.example.com", ""), ("a\n@example.org", ""),
            ("\"raw\"@example.org", ""), ("a@[192.0.2.1]", ""), ("\u{301}mark@example.org", ""),
        ] {
            assert_eq!(canonicalize(value).as_deref(), (!expected.is_empty()).then_some(expected), "{value}");
        }
        let long = format!("{}@example.org", "a".repeat(90));
        assert_eq!(canonicalize(&long).as_deref(), Some(long.as_str()));
    }
}
