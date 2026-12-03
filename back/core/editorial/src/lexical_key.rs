//! Historical lexical key with accents folded on Latin bases only.

use std::sync::LazyLock;

use regex::Regex;
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

/// NFKD after full case folding, retaining marks on non-Latin bases.
/// This deliberately follows names beginning with `LATIN `, not Unicode's
/// Script property, for compatibility with the earlier Topic title lock.
pub fn latin_mark_folded_words(text: &str) -> String {
    static ALNUM: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^[\p{L}\p{N}]$").expect("compiled editorial Unicode categories")
    });
    let folded = super::casefold(text);
    let mut buffer = String::new();
    let mut latin = false;
    for ch in folded.nfkd() {
        if is_combining_mark(ch) {
            if !latin && !buffer.is_empty() && !buffer.ends_with(' ') {
                buffer.push(ch);
            }
        } else {
            let scalar = u32::from(ch);
            let i = LATIN_NAMES.partition_point(|range| range.1 < scalar);
            latin = LATIN_NAMES.get(i).is_some_and(|range| range.0 <= scalar);
            let mut utf8 = [0; 4];
            buffer.push(if ALNUM.is_match(ch.encode_utf8(&mut utf8)) {
                ch
            } else {
                ' '
            });
        }
    }
    buffer
        .nfc()
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

// From CPython 3.14 UnicodeData 16.0.0, contiguous code point ranges for
// unicodedata.name(ch, "").startswith("LATIN "). Reuse the same Unicode
// data source and license as the case-folding table.
const LATIN_NAMES: &[(u32, u32)] = &[
    (0x41, 0x5a),
    (0x61, 0x7a),
    (0xc0, 0xd6),
    (0xd8, 0xf6),
    (0xf8, 0x2af),
    (0x1d00, 0x1d25),
    (0x1d62, 0x1d65),
    (0x1d6b, 0x1d77),
    (0x1d79, 0x1d9a),
    (0x1e00, 0x1eff),
    (0x2090, 0x209c),
    (0x2184, 0x2184),
    (0x271d, 0x271d),
    (0x2c60, 0x2c7c),
    (0x2c7e, 0x2c7f),
    (0xa722, 0xa76f),
    (0xa771, 0xa787),
    (0xa78b, 0xa7cd),
    (0xa7d0, 0xa7d1),
    (0xa7d3, 0xa7d3),
    (0xa7d5, 0xa7dc),
    (0xa7f5, 0xa7f7),
    (0xa7fa, 0xa7ff),
    (0xab30, 0xab5a),
    (0xab60, 0xab64),
    (0xab66, 0xab68),
    (0xfb00, 0xfb06),
    (0x1df00, 0x1df1e),
    (0x1df25, 0x1df2a),
];

#[test]
fn topic_title_compatibility() {
    assert_eq!(
        latin_mark_folded_words("Silvér—Orchids / Straße"),
        "silver orchids strasse"
    );
    assert_eq!(
        latin_mark_folded_words("É Τόνος / हिंदी ; Cafe\u{301}"),
        "e τόνοσ हिंदी cafe"
    );
    assert_eq!(latin_mark_folded_words(" ①—Ⅱ 👑 "), "1 ii");
}
