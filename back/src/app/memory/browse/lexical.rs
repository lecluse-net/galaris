//! Lexical evidence for library browsing. Only candidate IDs and scores go
//! into the common scope, temporal union and live source checks.
use std::sync::LazyLock;

use caseless::Caseless;
use regex::Regex;
use unicode_normalization::{UnicodeNormalization, char::canonical_combining_class};
use uuid::Uuid;

pub(in crate::app::memory) fn fold(text: &str) -> String {
    text.chars()
        .default_case_fold()
        .nfkd()
        .filter(|&ch| canonical_combining_class(ch) == 0)
        .collect()
}

pub(in crate::app::memory) fn personal_subject(folded: &str) -> bool {
    static PERSONAL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
        r"\b(?:mon|ma|mes|my)\s+(?:(?:tout(?:e)?s?|dernier(?:e)?s?|latest|most recent|recent(?:e)?s?|last|previous|propre(?:s)?|own)\s+)*",
        r"(?:prises? (?:de )?sang|bilans? sanguins?|analyses? (?:de sang|sanguines?|medicales?)|",
        r"dossiers? medicaux|dossier medical|resultats? (?:sanguins?|medicaux)|",
        r"blood (?:test|work)s?|medical (?:reports?|records?|results?)|lab (?:reports?|results?)|",
        r"factures?|devis|invoices?|quotes?|bulletins? de paie|payslips?|",
        r"releves? bancaires?|bank statements?|avis d['’]imposition|tax returns?)\b"
    )).unwrap()
    });
    PERSONAL.is_match(folded)
}

pub(in crate::app::memory) fn identity(query: &str) -> Option<Uuid> {
    let value = query.strip_prefix("memory://").unwrap_or(query);
    Uuid::try_parse(value.strip_prefix("document://").unwrap_or(value)).ok()
}

pub(in crate::app::memory) fn references(query: &str) -> Vec<Uuid> {
    static URI: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)(?:memory|document)://([0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12})").unwrap()
    });
    let mut ids = Vec::new();
    for found in URI.captures_iter(query) {
        let span = found.get(0).unwrap();
        let boundary = |c: char| c.is_alphanumeric() || matches!(c, '_' | '/');
        if query[..span.start()]
            .chars()
            .next_back()
            .is_some_and(|c| boundary(c) || c == ':')
            || query[span.end()..]
                .chars()
                .next()
                .is_some_and(|c| boundary(c) || c == '-')
        {
            continue;
        }
        if let Ok(id) = Uuid::try_parse(&found[1])
            && !ids.contains(&id)
        {
            ids.push(id);
            if ids.len() == 16 {
                break;
            }
        }
    }
    ids
}

/// A possessive coordinate request can name the authenticated Agent's own
/// scoped Contact. Only a direct lookup has the priority of an exact URI.
pub(in crate::app::memory) fn contact_reference(query: &str) -> (bool, bool) {
    static SELF: LazyLock<Regex> = LazyLock::new(|| Regex::new(concat!(
        r"\b(?:mon|ma|mes|my)\s+(?:(?:propre|personnelle?|personal|own)\s+)?",
        r"(e[ -]?mails?|mails?|courriels?|telephones?|phones?|numero\s+de\s+telephone|",
        r"numero|numbers?|adresses?|address(?:es)?|coordonnees|contact\s+(?:details|information))\b"
    )).unwrap());
    static PREPOSITION: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^\s+(?:de|du|d['’])\b").unwrap());
    static OF: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s+of\b").unwrap());
    static BOOK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s+book\b").unwrap());
    const LOOKUP: &str = "my connais connaissez connaissance sais savez rappelles rappeler donne donnez dis
        know knows remember have give tell please address email mail phone number telephone
        numero postale postal personnelle personnel personal propre own contact details information";
    let query = fold(query);
    let mut end = 0;
    let mut rest = String::new();
    for capture in SELF.captures_iter(&query) {
        let span = capture.get(0).unwrap();
        let tail = &query[span.end()..];
        let unrelated = match &capture[1] {
            "numero" => PREPOSITION.is_match(tail),
            "number" | "numbers" => OF.is_match(tail),
            "address" | "addresses" => BOOK.is_match(tail),
            _ => false,
        };
        if !unrelated {
            rest.push_str(&query[end..span.start()]);
            rest.push(' ');
            end = span.end();
        }
    }
    if end == 0 {
        return (false, false);
    }
    rest.push_str(&query[end..]);
    let direct = rest.split(|ch: char| !ch.is_alphanumeric()).all(|word| {
        word.is_empty() || super::excerpt::STOPWORDS.contains(word)
            || LOOKUP.split_whitespace().any(|allowed| word == allowed)
    });
    (true, direct)
}

#[cfg(test)]
mod tests {
    use super::contact_reference;

    #[test]
    fn direct_lookup_excludes_an_address_book_and_unrelated_numbers() {
        for query in ["mon numéro de dossier", "mon numéro d’ordre", "my address book", "my number of slots"] {
            assert_eq!(contact_reference(query), (false, false), "{query}");
        }
        assert_eq!(contact_reference("Donne-moi mon numéro de téléphone et celui de Luc"), (true, false));
        assert_eq!(contact_reference("Connais-tu mes coordonnées ?"), (true, true));
        assert_eq!(contact_reference("What is my personal email?"), (true, true));
    }
}
