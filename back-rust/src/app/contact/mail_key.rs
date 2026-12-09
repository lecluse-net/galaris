//! Offline comparison of email coordinates. Contact stores a case-folded
//! Unicode address, distinct from the user account login normalization.

use std::{collections::BTreeMap, sync::LazyLock};

use caseless::Caseless;
use idna::uts46::{AsciiDenyList, DnsLength, Hyphens, Uts46};
use regex::Regex;
use unicode_normalization::UnicodeNormalization;

const MAX_EMAIL_BYTES: usize = 254;
const MAX_FORM_CHARS: usize = 2_048;
const SPECIAL_USE: &[&str] = &["arpa", "invalid", "local", "localhost", "onion", "test"];

static SAFE_UNICODE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\A[\p{L}\p{N}\p{P}\p{S}][\p{L}\p{N}\p{P}\p{S}\p{M}]*\z")
        .expect("valid email character class")
});

static PRESENTATION: LazyLock<Regex> = LazyLock::new(|| {
    // Pydantic EmailStr accepts angle-address syntax after a conventional
    // display name. The display label is neither a coordinate nor a contact name.
    Regex::new(concat!(
        r#"\A\s*(?:(?:[\p{L}\p{N}_.!#$%&'*+/=\-?^`{|}~]+\s+)*"#,
        r#"[\p{L}\p{N}_.!#$%&'*+/=\-?^`{|}~]+|"(?:[^"\r\n]|\\")+")?\s*<(.+)>\s*\z"#
    ))
    .expect("valid angle-address pattern")
});

type Ranges = BTreeMap<&'static str, Vec<(u32, u32)>>;

// IDNA2008 PVALID & script ranges from Python idna 3.20 (Unicode 18.0.0),
// drawn from the Contact comparison reference. Keep the adjoining license.
static IDNA_RANGES: LazyLock<Ranges> = LazyLock::new(|| {
    serde_json::from_str(include_str!("mail-idna2008.json")).expect("embedded IDNA2008 ranges")
});

fn in_ranges(group: &str, ch: char) -> bool {
    let value = u32::from(ch);
    let ranges = &IDNA_RANGES[group];
    let next = ranges.partition_point(|&(start, _)| start <= value);
    next > 0 && value < ranges[next - 1].1
}

fn trim(value: &str) -> &str {
    value.trim_matches(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c))
}

fn valid_local(value: &str) -> bool {
    !value.is_empty()
        && !value.starts_with('.')
        && !value.ends_with('.')
        && !value.contains("..")
        && value.chars().all(|c| {
            !c.is_ascii() || c.is_ascii_alphanumeric() || ".!#$%&'*+-/=?^_`{|}~".contains(c)
        })
        && (value.is_ascii() || SAFE_UNICODE.is_match(value))
}

fn valid_domain_input(value: &str) -> bool {
    !value.is_empty()
        && value
            .chars()
            .all(|c| !c.is_ascii() || c.is_ascii_alphanumeric() || matches!(c, '-' | '.'))
        && (value.is_ascii() || SAFE_UNICODE.is_match(value))
}

fn valid_idna_label(label: &str) -> bool {
    let chars: Vec<_> = label.chars().collect();
    chars.iter().copied().enumerate().all(|(index, ch)| {
        if in_ranges("PVALID", ch) {
            return true;
        }
        // RFC 5892 ContextO. The carrier's UTS 46 mode is not, on its own,
        // the IDNA2008 allowlist. Format-control joiners are excluded above.
        let prev = index.checked_sub(1).map(|i| chars[i]);
        let next = chars.get(index + 1).copied();
        match ch {
            '·' => prev == Some('l') && next == Some('l'),
            '\u{375}' => next.is_some_and(|c| in_ranges("Greek", c)),
            '\u{5f3}' | '\u{5f4}' => prev.is_some_and(|c| in_ranges("Hebrew", c)),
            '\u{30fb}' => chars.iter().copied().any(|c| {
                c != ch
                    && (in_ranges("Han", c) || in_ranges("Hiragana", c) || in_ranges("Katakana", c))
            }),
            '\u{660}'..='\u{669}' => !chars.iter().any(|c| ('\u{6f0}'..='\u{6f9}').contains(c)),
            '\u{6f0}'..='\u{6f9}' => !chars.iter().any(|c| ('\u{660}'..='\u{669}').contains(c)),
            _ => false,
        }
    })
}

fn domain(raw: &str) -> Option<(String, usize)> {
    if !valid_domain_input(raw) {
        return None;
    }
    let uts46 = Uts46::new();
    let ascii = uts46
        .to_ascii(
            raw.as_bytes(),
            AsciiDenyList::STD3,
            Hyphens::Check,
            DnsLength::Verify,
        )
        .ok()?;
    if !ascii.contains('.')
        || !ascii.as_bytes().last().is_some_and(u8::is_ascii_alphabetic)
        || ascii.split('.').any(str::is_empty)
        || ascii
            .rsplit('.')
            .next()
            .is_some_and(|suffix| SPECIAL_USE.contains(&suffix))
    {
        return None;
    }
    let (value, valid) = uts46.to_unicode(ascii.as_bytes(), AsciiDenyList::STD3, Hyphens::Check);
    if valid.is_err() || !valid_domain_input(&value) || !value.split('.').all(valid_idna_label) {
        return None;
    }
    Some((value.into_owned(), ascii.len()))
}

/// A literal coordinate from the discovery journal or a persisted identity.
/// No contact name, quotes around the local part, or DNS checks are accepted.
pub(super) fn coordinate(raw: &str) -> Option<String> {
    let raw = trim(raw);
    if raw.len() > MAX_EMAIL_BYTES {
        return None;
    }
    let (local, host) = raw.split_once('@')?;
    if !valid_local(local) {
        return None;
    }
    let local: String = local.nfc().collect();
    let (host, wire_host_len) = domain(host)?;
    if !valid_local(&local) || local.len() + 1 + host.len().max(wire_host_len) > MAX_EMAIL_BYTES {
        return None;
    }
    Some(
        format!("{local}@{host}")
            .chars()
            .default_case_fold()
            .collect(),
    )
}

/// The Contact creation input has Pydantic EmailStr's outer presentation rules.
pub(super) fn address_book_input(raw: &str) -> Option<String> {
    if raw.contains(['\r', '\n']) || raw.chars().count() > MAX_FORM_CHARS {
        return None;
    }
    let address = PRESENTATION
        .captures(raw)
        .and_then(|captures| captures.get(1))
        .map_or(raw, |matched| matched.as_str());
    coordinate(address)
}

#[cfg(test)]
mod tests;
