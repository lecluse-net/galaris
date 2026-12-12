//! Evidence for a storage question or a request for a source in a specific language.
use std::{collections::HashSet, sync::LazyLock};

use regex::Regex;

use super::{STOPWORDS, fold, names_with_limit, query_terms, stem, terms};

type Words = HashSet<String>;

pub(super) struct Lookup {
    language: Option<Language>,
    topic: Words,
    names: Vec<Vec<String>>,
    storage: Option<Words>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Language {
    English,
    French,
}

const RESOURCE: &str = r"(?:notes?|documents?|rapports?|reports?|notices?|manuals?|guides?|instructions?|consignes?|articles?|versions?)";
const LANG: &str = r"(?:english|french|anglais(?:e?s?)?|fran[cç]ais(?:e?s?)?)";

fn source_query(query: &str) -> Option<Lookup> {
    static QUALIFIER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(
        r"(?i)\b(?:(english|french)\s+{RESOURCE}|{RESOURCE}\s+(?:(?:(?:rédigé|écrit)\w*\s+)?en\s+|written in\s+|in\s+)?({LANG}))\b"
    )).unwrap()
    });
    static READ: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"\b(?:find|retrieve|locate|read|show|open|look up|what|which|where|according to|retrouve[rz]?|cherch(?:e|er|ez)|lis|ouvre|montre|selon|d['’]apres|que dit|qu['’]indique|quel\w*|ou)\b"
    ).unwrap()
    });
    static OTHER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(
        r"\b(?:writ\w*|draft|creat\w*|translat\w*|redig\w*|ecri\w*|tradu\w*|sauf|except|plutot|instead|sans|without|not|pas|{LANG})\b"
    )).unwrap()
    });
    static MULTIPLE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\b(?:and|or|et|ou|sinon|otherwise|if|si)\b|[;!?]\s+\w").unwrap()
    });
    static FILLER: LazyLock<Words> = LazyLock::new(|| {
        terms(
        "selon après d'après according about described décrites écrit written please locate open read look up ouvrir ouvre lis lire dit indique"
    ).into_iter().collect()
    });
    let mut qualifiers = QUALIFIER
        .captures_iter(query)
        .filter(|m| !query[m.get(0).unwrap().end()..].starts_with('-'));
    let captures = qualifiers.next()?;
    if qualifiers.next().is_some() || !READ.is_match(&fold(query)) {
        return None;
    }
    let qualifier = captures.get(0)?;
    let remainder = format!(
        "{} {}",
        &query[..qualifier.start()],
        &query[qualifier.end()..]
    );
    if OTHER.is_match(&fold(&remainder)) || MULTIPLE.is_match(&remainder) {
        return None;
    }
    let language = match fold(captures.get(1).or_else(|| captures.get(2))?.as_str()).as_str() {
        "english" | "anglais" | "anglaise" | "anglaises" => Language::English,
        _ => Language::French,
    };
    let mut topic: Words = query_terms(&remainder)
        .into_iter()
        .filter(|w| !FILLER.contains(w))
        .collect();
    if topic.is_empty() {
        return None;
    }
    let names: Vec<_> = names_with_limit(&remainder, 6)
        .into_iter()
        .filter(|group| group.iter().all(|word| topic.contains(word)))
        .collect();
    for word in names.iter().flatten() {
        topic.remove(word);
    }
    Some(Lookup {
        language: Some(language),
        names,
        topic,
        storage: subject(&remainder, false),
    })
}

const EN: &str =
    r"(?:stor(?:e|ed)|keep|kept|fil(?:e|ed)|archiv(?:e|ed)|collect(?:ed)?|hous(?:e|ed))";
const FR: &str = r"(?:stock|rang|class|archiv|conserv|rassembl)(?:e|es|ee|ees|ent|ons|ez|er)";
const OBJECT: &str = r"([\p{L}\p{N}_'’ -]{1,100}?)";
const DEST: &str =
    r"(?:in(?:to)?|inside|under|on|at|behind|dans|sous|sur|derriere|au|aux|chez)\s+\S+";

fn subject(query: &str, direct: bool) -> Option<Words> {
    static REQUESTS: LazyLock<[Regex; 7]> = LazyLock::new(|| {
        [
            format!("where (?:is|are) {OBJECT} {EN}"),
            format!("where (?:do|should|can) (?:we|i|you) {EN} {OBJECT}"),
            format!("ou (?:sont|est) {FR} {OBJECT}"),
            format!("ou (?:sont|est) {OBJECT} {FR}"),
            format!("ou {FR}(?:-t)?-on {OBJECT}"),
            format!("(?:rangement|stockage|archivage|classement) (?:de |des |du |d['’]){OBJECT}"),
            format!("(?:filing|archiving|storage of) {OBJECT}"),
        ]
        .map(|pattern| Regex::new(&format!(r"\b{pattern}$")).unwrap())
    });
    static ATTRIBUTION: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"\s+(?:according to|selon|d['’]apres|(?:decrites?|described) (?:dans|in))(?: (?:la|le|the))?$"
    ).unwrap()
    });
    static OTHER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\b(?:et|and|or|but|mais|without|sans|instead|plutot|not|pas)\b|[;!?].*\w")
            .unwrap()
    });
    static OR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bou\b").unwrap());
    static PREFIX: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"^(?:(?:find|show|open|read|locate|retrieve|retrouve|cherche|ouvre|lis|montre)(?:-moi)?\s+)?(?:(?:the|a|an|le|la|les|une?|about|on|for|sur|concernant|pour)\s+)*$"
    ).unwrap()
    });
    let folded = fold(query);
    let text = ATTRIBUTION.replace(folded.trim_matches([' ', '?', '.', '!', ',', '\n']), "");
    if (direct && !text.starts_with("where ") && !text.starts_with("ou "))
        || OTHER.is_match(&text)
        || OR.is_match(query)
    {
        return None;
    }
    for (index, request) in REQUESTS.iter().enumerate() {
        let Some(m) = request.captures(&text) else {
            continue;
        };
        let start = m.get(0)?.start();
        if (direct && start != 0) || (index >= 5 && !PREFIX.is_match(&text[..start])) {
            continue;
        }
        let words: Words = terms(&m[1]).into_iter().collect();
        if (1..=6).contains(&words.len()) {
            return Some(words);
        }
    }
    None
}

pub(super) fn parse(query: &str) -> Option<Lookup> {
    source_query(query).or_else(|| {
        Some(Lookup {
            language: None,
            topic: Words::new(),
            names: vec![],
            storage: Some(subject(query, true)?),
        })
    })
}

// Keep punctuation in paths and decimals. A semicolon ends a placement, but
// does not start a new language run.
fn sentences(text: &str, storage: bool) -> impl Iterator<Item = &str> {
    let mut previous = ' ';
    text.split(move |c: char| {
        let boundary = c == '\n'
            || (storage && c == ';')
            || (c.is_whitespace() && matches!(previous, '.' | '!' | '?'));
        previous = c;
        boundary
    })
    .map(str::trim)
    .filter(|s| !s.is_empty())
}

fn assignment<'a>(subject: &Words, heading: &Words, body: &'a str) -> Option<&'a str> {
    static UNASSERTED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r#"\b(?:if|whether|unless|maybe|perhaps|might|could|not|never|formerly|previously|without|no longer|si|peut-etre|pourrait|pas|plus|jamais|anciennement|autrefois|sans)\b|[«»“”"]"#
    ).unwrap()
    });
    static FIELD: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(?:emplacement|lieu de stockage|storage location|location)\s*[:=]\s*\S+")
            .unwrap()
    });
    static BREAK: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)\s*(?:,|:)\s*|\s+(?:and|but|et|mais)\s+").unwrap());
    static PLACEMENT: LazyLock<[Regex; 2]> = LazyLock::new(|| {
        [
            format!(r"{OBJECT}\s+(?:are|is|sont|est)\s+(?:(?:{EN}|{FR})\s+)?{DEST}"),
            format!(r"^\s*(?:(?:we|i|nous|on)\s+)?(?:{EN}|{FR})\s+{OBJECT}\s+{DEST}"),
        ]
        .map(|pattern| Regex::new(&pattern).unwrap())
    });
    for sentence in sentences(body, true) {
        let folded = fold(sentence);
        if sentence.ends_with('?') || UNASSERTED.is_match(&folded) {
            continue;
        }
        if subject == heading && FIELD.is_match(&folded) {
            return Some(sentence);
        }
        let mut start = 0;
        let mut previous_end = 0;
        let mut answer: Option<usize> = None;
        let mut prior = false;
        for (end, next) in BREAK
            .find_iter(sentence)
            .map(|m| (m.start(), m.end()))
            .chain(std::iter::once((sentence.len(), sentence.len())))
        {
            let clause = fold(&sentence[start..end]);
            for pattern in PLACEMENT.iter() {
                if let Some(m) = pattern.captures(&clause) {
                    if let Some(offset) = answer {
                        return Some(sentence[offset..previous_end].trim());
                    }
                    if terms(&m[1]).into_iter().collect::<Words>() == *subject {
                        answer = Some(if prior { start } else { 0 });
                        break;
                    }
                    prior = true;
                }
            }
            previous_end = end;
            start = next;
        }
        if let Some(offset) = answer {
            return Some(sentence[offset..].trim());
        }
    }
    None
}

fn segment_language(segment: &str, previous: Option<Language>) -> Option<Language> {
    let folded = fold(segment);
    let words: HashSet<_> = folded.split(|c: char| !c.is_alphabetic()).collect();
    let count = |markers: &str| {
        markers
            .split_whitespace()
            .filter(|w| words.contains(w))
            .count() as i32
    };
    let en = count(
        "the this these their its our your are is was were does has will must from for with in of to on and by",
    );
    let fr = count(
        "le la les des du aux une cette notre leur sont est doit depuis dans pour avec sur par et au",
    );
    match en - fr {
        2.. => Some(Language::English),
        ..=-2 => Some(Language::French),
        1 if previous == Some(Language::English) => previous,
        -1 if previous == Some(Language::French) => previous,
        0 if en == 0 => previous,
        _ => None,
    }
}

impl Lookup {
    fn supports_run(&self, title: &str, heading: &Words, run: &str) -> bool {
        let passage = if let Some(subject) = &self.storage {
            let Some(answer) = assignment(subject, heading, run) else {
                return false;
            };
            answer
        } else {
            run
        };
        if !self.names.is_empty() {
            let folded = fold(&format!("{title} {passage}"));
            let tokens: Vec<_> = folded
                .split(|c: char| !c.is_alphanumeric())
                .filter(|w| !w.is_empty() && !STOPWORDS.contains(w))
                .map(stem)
                .collect();
            if !self.names.iter().any(|name| {
                tokens
                    .windows(name.len())
                    .any(|part| part.iter().copied().eq(name.iter().map(String::as_str)))
            }) {
                return false;
            }
        }
        self.storage.is_some()
            || self.topic.is_empty()
            || self.topic == *heading
            || terms(passage).iter().any(|word| self.topic.contains(word))
    }

    pub(super) fn supports(&self, title: &str, excerpt: &str) -> bool {
        let body = &excerpt[..excerpt
            .char_indices()
            .nth(8000)
            .map_or(excerpt.len(), |(i, _)| i)];
        let heading = terms(title).into_iter().collect();
        let Some(requested) = self.language else {
            return self.supports_run(title, &heading, body);
        };
        let mut current = None;
        let mut start = None;
        let mut end = 0;
        for segment in sentences(body, false) {
            current = segment_language(segment, current);
            if current == Some(requested) {
                let offset = segment.as_ptr() as usize - body.as_ptr() as usize;
                start.get_or_insert(offset);
                end = offset + segment.len();
            } else if let Some(offset) = start.take()
                && self.supports_run(title, &heading, &body[offset..end])
            {
                return true;
            }
        }
        start.is_some_and(|offset| self.supports_run(title, &heading, &body[offset..end]))
    }
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn locations_require_an_assertion_about_the_requested_object() {
        let filters = parse("Où range-t-on les filtres ?").unwrap();
        assert!(filters.supports("", "Rangez les filtres sous la paillasse."));
        assert!(filters.supports("Filtres", "Emplacement : tiroir 42."));
        assert!(!filters.supports("Filtres à air", "Emplacement : tiroir 42."));
        for text in [
            "Les filtres sont prêts, les lentilles sont dans la réserve.",
            "Si les filtres sont dans la réserve, prévenir le responsable.",
            "Les filtres ne sont plus rangés dans le bac.",
            "Les filtres sont dans la caisse ?",
        ] {
            assert!(!filters.supports("", text), "{text}");
        }
        let backups = parse("Where should we keep the backups?").unwrap();
        assert!(backups.supports("", "Keep the backups in /vault/v3.1/dump.tar.gz."));
        assert!(!backups.supports("", "The backups are no longer in the vault."));
    }

    #[test]
    fn source_language_and_topic_must_match_the_same_passage() {
        let query = parse("Find the English note on calibration.").unwrap();
        assert!(query.supports("", "La porte est close. The calibration kits are ready."));
        assert!(!query.supports(
            "",
            "The door is closed. Les kits de calibration sont prêts."
        ));
        assert!(query.supports("Calibration", "The value is 35."));
        assert!(!query.supports("Calibration history", "The value is 35."));
        let lookup =
            parse("Where are the nitrates stored according to the French report?").unwrap();
        assert!(lookup.supports("", "Les nitrates sont rangés dans le bac."));
        assert!(!lookup.supports("", "Les nitrates sont prêts. The nitrates are in the bin."));
    }

    #[test]
    fn alternatives_translation_and_writing_do_not_request_source_evidence() {
        for query in [
            "Où sont rangés les filtres ou les archives ?",
            "Find the English note or the test report about calibration.",
            "Translate the note on calibration into French.",
            "Write an English note about calibration.",
            "Find the report on the French note-taking method.",
            "Réponds en anglais avec les informations de calibration.",
        ] {
            assert!(parse(query).is_none(), "{query}");
        }
    }
}
